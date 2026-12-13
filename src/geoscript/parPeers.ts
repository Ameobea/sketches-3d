/**
 * Main-thread side of `par_map` regions: a page-wide pool of peer workers. An owner blocked in
 * its region can't spawn anything itself, so it posts the region over a port and the pool points
 * idle peers at it, spawning more while the core and memory budgets allow.
 */
import { coreTokenCount, getCoreTokens } from './coreTokens';
import { ledgerBytes, ledgerTotalBytes } from './memLedger';
import type { ParRegion } from './parRegion';
import { WorkerManager } from './workerManager';

interface Peer {
  manager: WorkerManager;
  ctxPtr: Promise<number>;
  /** The owner whose region it is serving. */
  serving: MessagePort | null;
  /** Regions it has yet to finish, which run one after another on `tail`. */
  queued: number;
  tail: Promise<unknown>;
}

const IDLE_TRIM_MS = 10_000;
/**
 * Every instance reserves address space for each of its wasm memories whether or not it uses
 * them, and a page that runs out can't create another: about 25 instances with CGAL and Clipper2
 * loaded. This leaves room for the page's own workers.
 */
const MAX_PEERS = 15;
/** A peer whose memory grew past this is replaced instead of kept warm. */
const RECYCLE_BYTES = 1 << 30;
/** What a peer is assumed to reach when nothing on the page says otherwise. */
const PEER_FLOOR_BYTES = 64 << 20;

/**
 * Committed wasm memory the page's geoscript instances may add up to before `par_map` stops
 * adding peers. Wasm memory never shrinks, so this is checked when spawning and nowhere else.
 */
export const parMemory = {
  budgetBytes: (Math.min((navigator as { deviceMemory?: number }).deviceMemory ?? 8, 32) / 4) * 2 ** 30,
};

const peers: Peer[] = [];
/** What the last peer to finish a region had committed, for when none are left to ask. */
let lastPeerBytes = 0;
let idleTrim: ReturnType<typeof setTimeout> | null = null;

const drop = (peer: Peer) => {
  if (!peers.includes(peer)) {
    return;
  }
  peer.manager.terminate();
  peers.splice(peers.indexOf(peer), 1);
};

const settle = () => {
  if (idleTrim !== null) {
    clearTimeout(idleTrim);
    idleTrim = null;
  }
  if (peers.length && peers.every(p => !p.serving)) {
    idleTrim = setTimeout(() => {
      idleTrim = null;
      [...peers].forEach(drop);
    }, IDLE_TRIM_MS);
  }
};

const serve = (owner: MessagePort, region: ParRegion, init: unknown[]) => {
  const want = Math.min(region.ends.length - 1, coreTokenCount(getCoreTokens()) - 1, MAX_PEERS);
  // An owner blocks in one region at a time, so a peer still on one of its regions is on a
  // finished one, typically because it was still starting up when the region ended.
  const free = peers.filter(p => !p.serving).concat(peers.filter(p => p.serving === owner));
  // A new peer is expected to grow to what the largest one has. The owner says little about
  // that: it holds the whole program's values, a peer one item's.
  const each = Math.max(
    PEER_FLOOR_BYTES,
    ...(peers.length ? peers.map(p => ledgerBytes(p.manager.slot)) : [lastPeerBytes])
  );
  const room = Math.max(0, Math.floor((parMemory.budgetBytes - ledgerTotalBytes()) / each));
  // The cap is the page's: peers busy with another owner's region count against it too.
  for (let spawned = 0; free.length < want && spawned < room && peers.length < MAX_PEERS; spawned += 1) {
    const manager = new WorkerManager(true);
    const ctxPtr = (manager.getWorker().init as (...args: unknown[]) => Promise<number>)(...init);
    const peer = { manager, ctxPtr, serving: null, queued: 0, tail: Promise.resolve() };
    peers.push(peer);
    free.push(peer);
  }
  for (const peer of free.slice(0, want)) {
    peer.serving = owner;
    peer.queued += 1;
    peer.tail = peer.tail
      .then(() => peer.ctxPtr)
      .then(ctxPtr => peer.manager.getWorker().serveRegion(ctxPtr, region))
      .then(
        ({ trapped }) => {
          peer.queued -= 1;
          if (!peer.queued) {
            peer.serving = null;
          }
          lastPeerBytes = ledgerBytes(peer.manager.slot);
          if (trapped || lastPeerBytes > RECYCLE_BYTES) {
            drop(peer);
          }
        },
        // terminated under the call by `closeParPort`, or it couldn't be created
        () => drop(peer)
      )
      .finally(settle);
  }
  settle();
};

/** `[pool's end, the end an owning worker posts its regions to]`. */
export const openParPort = (): [MessagePort, MessagePort] => {
  const { port1, port2 } = new MessageChannel();
  port1.onmessage = ({ data }: MessageEvent<{ region: ParRegion; init: unknown[] }>) =>
    serve(port1, data.region, data.init);
  return [port1, port2];
};

/** For an owner that was terminated: its region dies with it, so its peers are stuck in it. */
export const closeParPort = (port: MessagePort | null) => {
  if (!port) {
    return;
  }
  port.close();
  peers.filter(p => p.serving === port).forEach(drop);
  settle();
};
