import assert from 'node:assert/strict';
import { test } from 'node:test';
import { Worker } from 'node:worker_threads';
import { acquireCore, releaseCores, tryAcquireCores, type CoreTokens } from './coreTokens';

const makeTokens = (count: number) => new Int32Array(new SharedArrayBuffer((1 + count) * 4)) as CoreTokens;

test('tokens are handed out up to the budget and reclaimed per owner', () => {
  const tokens = makeTokens(3);
  assert.equal(tryAcquireCores(tokens, 1, 2), 2);
  assert.equal(tryAcquireCores(tokens, 2, 5), 1);
  assert.equal(tryAcquireCores(tokens, 3, 1), 0);
  releaseCores(tokens, 1, 1);
  assert.equal(tryAcquireCores(tokens, 3, 5), 1);
  // What a terminated worker's manager does: everything that owner still holds comes back.
  releaseCores(tokens, 1);
  releaseCores(tokens, 3);
  assert.deepEqual([...tokens.subarray(1)], [0, 0, 2]);
});

test('a blocked acquire wakes when another thread releases', async () => {
  const tokens = makeTokens(1);
  const held = new Worker(
    `const { workerData: t, parentPort } = require('node:worker_threads');
     Atomics.store(t, 1, 7);
     parentPort.postMessage('held');
     setTimeout(() => { Atomics.store(t, 1, 0); Atomics.add(t, 0, 1); Atomics.notify(t, 0); }, 50);`,
    { eval: true, workerData: tokens }
  );
  await new Promise(resolve => held.once('message', resolve));
  const start = performance.now();
  acquireCore(tokens, 9);
  assert.ok(performance.now() - start >= 40);
  assert.equal(tokens[1], 9);
  await held.terminate();
});
