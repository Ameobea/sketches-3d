// yes this is 100% vibecoded

import express, { type Request, type Response } from 'express';
import puppeteer, { type Page, type Browser } from 'puppeteer';
import sharp from 'sharp';
import { gzipSync } from 'node:zlib';
import { POLICY_ARGS } from './policy.ts';

const app = express();
const port = Number(process.env.PORT ?? 5812);

// macOS (dev) can't create a WebGL2 context under SwiftShader, so use ANGLE's Metal backend
// (real GPU); Linux servers use software SwiftShader, which Chrome 130+ only allows behind
// `--enable-unsafe-swiftshader` (`--use-gl=swiftshader` no longer yields a context).
const GL_ARGS =
  process.platform === 'darwin'
    ? ['--use-gl=angle', '--use-angle=metal']
    : ['--use-gl=angle', '--use-angle=swiftshader', '--enable-unsafe-swiftshader'];

const BROWSER_ARGS = [
  '--no-sandbox',
  '--disable-setuid-sandbox',
  '--disable-dev-shm-usage',
  ...GL_ARGS,
  '--enable-webgl',
  '--ignore-gpu-blacklist',
];

/**
 * Browsers are pooled (one per concurrent render, so pages never share a GPU process) and serve one
 * page at a time, keeping HTTP and compiled-shader caches across pages; `RENDER_REUSE_BROWSER=0`
 * launches one per render instead. Origin storage is wiped before each navigation, and a closed
 * page's renderer is killed: left alone it keeps burning a core for up to ~30 s. Idle browsers are
 * closed after `IDLE_BROWSER_MS`.
 */
const REUSE_BROWSER = process.env.RENDER_REUSE_BROWSER !== '0';
const MAX_PAGES_PER_BROWSER = 100;
const IDLE_BROWSER_MS = 60_000;
const idleBrowsers = new Map<string, Browser[]>();
const pagesServed = new WeakMap<Browser, number>();
const idleTimers = new WeakMap<Browser, NodeJS.Timeout>();

const rendererPids = async (browser: Browser): Promise<number[]> => {
  const cdp = await browser.target().createCDPSession();
  const { processInfo } = await cdp.send('SystemInfo.getProcessInfo');
  await cdp.detach();
  return processInfo.filter(p => p.type === 'renderer').map(p => p.id);
};

interface CompositionRender {
  versionId: number;
  abortController: AbortController;
}

interface MaterialRender {
  abortController: AbortController;
}

const activeCompositionRenders = new Map<string, CompositionRender>();
const activeMaterialRenders = new Map<string, MaterialRender>();

// Keeps a benchmarked page from being throttled as a background renderer.
const BENCH_ARGS = [
  '--disable-background-timer-throttling',
  '--disable-renderer-backgrounding',
  '--disable-backgrounding-occluded-windows',
];

// What the DevTools Performance panel records, minus screenshots; `blink.user_timing` carries
// the harness' per-run marks.
const TRACE_CATEGORIES = [
  '-*',
  'devtools.timeline',
  'disabled-by-default-devtools.timeline',
  'disabled-by-default-devtools.timeline.frame',
  'disabled-by-default-devtools.timeline.stack',
  'disabled-by-default-v8.cpu_profiler',
  'disabled-by-default-v8.cpu_profiler.hires',
  'v8.execute',
  'blink.user_timing',
  'blink.console',
  'toplevel',
  'loading',
  'latencyInfo',
];

const PROD_TRANSIENT_URL = 'https://3d.ameo.design/geotoy/render';
// Overridable so a second instance can render a worktree's dev server.
const DEV_TRANSIENT_URL = (process.env.GEOTOY_DEV_URL ?? 'http://localhost:4800') + '/geotoy/render';


interface TransientRenderOptions {
  /** 'png' (default) | 'avif' | 'jpeg' */
  format?: 'png' | 'avif' | 'jpeg';
  /** Viewport width in pixels. Defaults to 800. */
  width?: number;
  /** Viewport height in pixels. Defaults to 800. */
  height?: number;
  /** Quality for lossy formats (avif/jpeg). 0-100. */
  quality?: number;
  /** If true, navigate to the local dev frontend instead of the prod URL. */
  dev?: boolean;
  /** Readiness timeout in ms before failing with captured diagnostics. */
  timeoutMs?: number;
  /** Debug material applied to all meshes before capture: 'normal' | 'wireframe' | 'wireframe-xray'. */
  materialOverride?: 'normal' | 'wireframe' | 'wireframe-xray';
  /** `geotoy eval`: serialize the run's outputs to JSON instead of rendering an image. */
  eval?: unknown;
  /** Benchmark request: re-run in place and report timings instead of rendering. */
  bench?: unknown;
  /** Bench only: capture a DevTools trace of the timed runs. */
  trace?: boolean;
}

interface TransientRenderBody {
  tree?: unknown;
  metadata?: unknown;
  options?: TransientRenderOptions;
}

/** How a render page signalled completion: a normal frame, or an eval/bench JSON payload. */
type ReadySignal = { kind: 'render' } | { kind: 'eval'; json: string } | { kind: 'bench'; json: string };

async function setupPage(
  page: Page,
  url: string,
  abortController: AbortController,
  opts: {
    width?: number;
    height?: number;
    timeoutMs?: number;
    trace?: boolean;
  } = {}
): Promise<{
  promise: Promise<ReadySignal>;
  getDiagnostics: () => string[];
  isTracing: () => boolean;
  /** Disarms the readiness timeout; call once the render is over however it ended. */
  dispose: () => void;
}> {
  await page.setViewport({ width: opts.width ?? 600, height: opts.height ?? 600 });
  const timeoutMs = opts.timeoutMs ?? 30 * 60 * 1000;

  // Capture in-page failures (console errors/warnings, uncaught exceptions, failed
  // requests) so a hung or broken render can report *why* instead of a bare timeout.
  let tracing = false;
  const diagnostics: string[] = [];
  const pushDiag = (line: string) => {
    if (diagnostics.length < 100) diagnostics.push(line);
  };
  page.on('console', msg => {
    const type = msg.type();
    if (type === 'error' || type === 'warning' || type === 'warn') {
      pushDiag(`[console.${type}] ${msg.text()}`);
    }
  });
  page.on('pageerror', err => pushDiag(`[pageerror] ${err.stack || err.message || String(err)}`));
  page.on('requestfailed', req => {
    const failure = req.failure();
    if (failure && failure.errorText !== 'net::ERR_ABORTED') {
      pushDiag(`[requestfailed] ${req.url()} — ${failure.errorText}`);
    }
  });
  await page.evaluateOnNewDocument(() => {
    window.addEventListener('unhandledrejection', e => {
      const reason = (e as PromiseRejectionEvent).reason;
      console.error('[unhandledrejection]', reason && reason.stack ? reason.stack : String(reason));
    });
  });

  let settleReady!: (signal: ReadySignal) => void;
  let failReady!: (err: Error) => void;
  let dispose = () => {};
  const renderReadyPromise = new Promise<ReadySignal>((resolve, reject) => {
    const timeout = setTimeout(() => reject(new Error(`Render timed out after ${timeoutMs}ms`)), timeoutMs);

    const onAbort = () => {
      clearTimeout(timeout);
      reject(new Error('Render cancelled by newer request'));
    };

    if (abortController.signal.aborted) {
      clearTimeout(timeout);
      reject(new Error('Render cancelled by newer request'));
      return;
    }

    abortController.signal.addEventListener('abort', onAbort);
    const settle = () => {
      clearTimeout(timeout);
      abortController.signal.removeEventListener('abort', onAbort);
    };
    dispose = settle;
    settleReady = signal => {
      settle();
      resolve(signal);
    };
    failReady = err => {
      settle();
      reject(err);
    };
  });

  // If navigation throws before this promise is awaited, a later timeout rejection must not
  // become an unhandled rejection (which exits the process); the real awaiter still sees it.
  renderReadyPromise.catch(() => {});

  // Awaited: an un-awaited binding can miss the navigation, leaving the page's readiness
  // call a silent no-op that only surfaces as a timeout.
  await Promise.all([
    page.exposeFunction('onRenderReady', () => settleReady({ kind: 'render' })),
    // A geoscript run error / wasm panic — fail the render with the message instead of
    // capturing a blank frame, so the CLI reports why.
    page.exposeFunction('onRenderError', (msg: string) =>
      failReady(new Error(typeof msg === 'string' && msg.length ? msg : 'Geoscript run failed'))
    ),
    // Eval mode: the page serialized the run's outputs to JSON instead of rendering.
    page.exposeFunction('onEvalReady', (json: string) =>
      settleReady({ kind: 'eval', json: typeof json === 'string' ? json : String(json) })
    ),
    page.exposeFunction('onBenchReady', (json: string) =>
      settleReady({ kind: 'bench', json: typeof json === 'string' ? json : String(json) })
    ),
    // The bench harness awaits this before its timed runs, so tracing excludes boot + warmup.
    page.exposeFunction('onBenchPhase', async (phase: string) => {
      if (phase === 'timed' && opts.trace && !tracing) {
        tracing = true;
        await page.tracing.start({ categories: TRACE_CATEGORIES });
      }
    }),
  ]);

  // The network policy lives in the browser's proxy config (see POLICY_PAC); here only a
  // main-frame navigation off the target origin is caught, failing fast instead of timing out.
  const targetOrigin = new URL(url).origin;
  page.on('framenavigated', frame => {
    const origin = URL.parse(frame.url())?.origin;
    if (frame === page.mainFrame() && origin && origin !== targetOrigin) {
      failReady(new Error(`Page navigated away from the render target: ${frame.url()}`));
    }
  });

  return {
    promise: renderReadyPromise,
    getDiagnostics: () => diagnostics,
    isTracing: () => tracing,
    dispose: () => dispose(),
  };
}

interface RenderOpts {
  /** Output image post-processing. If unset, AVIF q70 (legacy thumbnail behavior). */
  encode?: (raw: Uint8Array) => Promise<Buffer>;
  /** Viewport dimensions. */
  width?: number;
  height?: number;
  /** Dev mode: skip the prod network policy so localhost frontends load. */
  allowLocalhost?: boolean;
  /** Setup hook called before navigation (e.g. `evaluateOnNewDocument` for payload injection). */
  beforeNavigate?: (page: Page) => Promise<void>;
  /** Readiness timeout in ms before the render fails (with captured diagnostics). */
  timeoutMs?: number;
  /** Bench request: launch with anti-throttling flags. */
  bench?: boolean;
  /** Bench: record a DevTools trace of the timed runs, returned gzipped. */
  trace?: boolean;
}

type RenderOutput = Buffer | { evalJson: string } | { benchJson: string; traceGz: Buffer | null };

async function render(
  url: string,
  abortController: AbortController,
  opts: RenderOpts = {}
): Promise<RenderOutput> {
  const args = [
    ...BROWSER_ARGS,
    ...(opts.bench ? BENCH_ARGS : []),
    // Dev pages live on localhost, so the policy is prod-only.
    ...(opts.allowLocalhost ? [] : POLICY_ARGS),
  ];
  const poolKey = args.join(' ');
  const pooled = REUSE_BROWSER ? idleBrowsers.get(poolKey)?.pop() : undefined;
  if (pooled) clearTimeout(idleTimers.get(pooled));
  else console.log('Launching browser...');
  const browser: Browser =
    pooled ??
    (await puppeteer.launch({
      // Over a pipe, Chrome exits when this process does, however it dies.
      pipe: true,
      // Without a spare renderer, the page's renderer is the one that appears after `before`.
      args: REUSE_BROWSER ? [...args, '--disable-features=SpareRendererForSitePerProcess'] : args,
    }));
  const before = REUSE_BROWSER ? new Set(await rendererPids(browser)) : null;
  let page: Page | null = null;

  try {
    page = await browser.newPage();
    const {
      promise: renderReadyPromise,
      getDiagnostics,
      isTracing,
      dispose,
    } = await setupPage(page, url, abortController, {
      width: opts.width,
      height: opts.height,
      timeoutMs: opts.timeoutMs,
      trace: opts.trace,
    });

    if (opts.beforeNavigate) {
      await opts.beforeNavigate(page);
    }
    if (REUSE_BROWSER) {
      const cdp = await page.createCDPSession();
      await cdp.send('Storage.clearDataForOrigin', {
        origin: new URL(url).origin,
        storageTypes: 'cookies,file_systems,indexeddb,local_storage,cache_storage,service_workers',
      });
      await cdp.detach();
    }

    try {
      console.log(`Navigating to ${url}...`);
      await page.goto(url, { waitUntil: 'domcontentloaded', timeout: 60000 });

      console.log('Waiting for visualization to signal readiness...');
      const ready = await renderReadyPromise;

      if (ready.kind === 'eval') {
        console.log('Received eval result.');
        return { evalJson: ready.json };
      }
      if (ready.kind === 'bench') {
        const raw = isTracing() ? await page.tracing.stop() : null;
        const traceGz = raw ? gzipSync(raw) : null;
        console.log(`Received bench result${raw ? ` + trace (${raw.length} bytes raw)` : ''}.`);
        return { benchJson: ready.json, traceGz };
      }

      console.log('Taking screenshot...');
      // Re-encoded below, so the capture's own PNG settings don't reach the output bytes.
      const screenshotBuffer = await page.screenshot({ optimizeForSpeed: true });

      const encode = opts.encode ?? (raw => sharp(raw).avif({ quality: 70, effort: 7 }).toBuffer());
      const encoded = await encode(screenshotBuffer);

      console.log('Successfully captured + encoded screenshot.');

      return encoded;
    } catch (err) {
      const diags = getDiagnostics();
      const base = err instanceof Error ? err.message : String(err);
      const enriched = new Error(diags.length ? `${base}\n\nBrowser diagnostics:\n${diags.join('\n')}` : base);
      (enriched as Error & { diagnostics?: string[] }).diagnostics = diags;
      throw enriched;
    } finally {
      dispose();
    }
  } finally {
    if (before) {
      const mine = (await rendererPids(browser).catch(() => [])).filter(p => !before.has(p));
      await Promise.race([page?.close(), new Promise(r => setTimeout(r, 2000))]).catch(() => {});
      for (const pid of mine) {
        try {
          process.kill(pid, 'SIGKILL');
        } catch {}
      }
      const served = (pagesServed.get(browser) ?? 0) + 1;
      pagesServed.set(browser, served);
      if (browser.connected && served < MAX_PAGES_PER_BROWSER) {
        idleBrowsers.set(poolKey, [...(idleBrowsers.get(poolKey) ?? []), browser]);
        const timer = setTimeout(() => {
          idleBrowsers.set(
            poolKey,
            (idleBrowsers.get(poolKey) ?? []).filter(b => b !== browser)
          );
          void browser.close().catch(() => {});
        }, IDLE_BROWSER_MS);
        timer.unref();
        idleTimers.set(browser, timer);
      } else {
        await browser.close();
      }
    } else {
      console.log('Closing browser...');
      await browser.close();
    }
  }
}

app.get('/render/:id', async (req: Request, res: Response) => {
  const sceneId = req.params.id;
  const adminToken = req.query.admin_token as string | undefined;
  const versionID = req.query.version_id as string | undefined;

  if (!/^[0-9]+$/.test(sceneId)) {
    return res.status(400).send('Invalid scene ID');
  }

  const versionNum = parseInt(versionID!, 10);
  if (isNaN(versionNum)) {
    return res.status(400).send('Invalid version ID');
  }

  // Check if there's already an active render for this composition
  const existingRender = activeCompositionRenders.get(sceneId);
  if (existingRender) {
    if (versionNum <= existingRender.versionId) {
      // New request is for an older or same version, reject it
      console.log(
        `Rejecting render request for composition ${sceneId} version ${versionNum} (current: ${existingRender.versionId})`
      );
      return res.status(409).send('A render for a newer or equal version is already in progress');
    } else {
      // New request is for a newer version, cancel the old one
      console.log(
        `Cancelling render for composition ${sceneId} version ${existingRender.versionId} (new: ${versionNum})`
      );
      existingRender.abortController.abort();
    }
  }

  const abortController = new AbortController();
  activeCompositionRenders.set(sceneId, { versionId: versionNum, abortController });

  try {
    const baseUrl = 'https://3d.ameo.design/geotoy/edit/';
    const url = `${baseUrl}${sceneId}?render=true&quality=high&admin_token=${adminToken}&version_id=${versionID}`;
    const screenshot = await render(url, abortController);
    res.set('Content-Type', 'image/avif');
    res.send(screenshot as Buffer);
  } catch (error) {
    if (error instanceof Error && error.message === 'Render cancelled by newer request') {
      console.log(`Render for composition ${sceneId} version ${versionNum} was cancelled`);
      return res.status(409).send('Render cancelled due to newer request');
    }
    console.error(error);
    res.status(500).send('Error generating screenshot');
  } finally {
    // Clean up tracking - only if this is still the active render
    const currentRender = activeCompositionRenders.get(sceneId);
    if (currentRender && currentRender.versionId === versionNum) {
      activeCompositionRenders.delete(sceneId);
    }
  }
});

app.get('/render_material/:id', async (req: Request, res: Response) => {
  const materialId = req.params.id;
  const adminToken = req.query.admin_token as string | undefined;

  if (!/^[0-9]+$/.test(materialId)) {
    return res.status(400).send('Invalid material ID');
  }

  // Check if there's already an active render for this material
  const existingRender = activeMaterialRenders.get(materialId);
  if (existingRender) {
    console.log(`Cancelling existing render for material ${materialId}`);
    existingRender.abortController.abort();
  }

  const abortController = new AbortController();
  activeMaterialRenders.set(materialId, { abortController });

  try {
    const baseUrl = 'https://3d.ameo.design/geotoy/material/preview/';
    const url = `${baseUrl}${materialId}?render=true&quality=high&admin_token=${adminToken}`;
    const screenshot = await render(url, abortController);
    res.set('Content-Type', 'image/avif');
    res.send(screenshot as Buffer);
  } catch (error) {
    if (error instanceof Error && error.message === 'Render cancelled by newer request') {
      console.log(`Render for material ${materialId} was cancelled`);
      return res.status(409).send('Render cancelled due to newer request');
    }
    console.error(error);
    res.status(500).send('Error generating screenshot');
  } finally {
    activeMaterialRenders.delete(materialId);
  }
});

const jsonBodyParser = express.json({ limit: '50mb' });

app.post('/render_transient', jsonBodyParser, async (req: Request, res: Response) => {
  const body = req.body as TransientRenderBody | undefined;
  if (!body || typeof body !== 'object') {
    return res.status(400).send('Invalid JSON body');
  }
  const tree = body.tree;
  const metadata = body.metadata ?? {};
  if (tree !== undefined && (tree === null || typeof tree !== 'object')) {
    return res.status(400).send('`tree` must be an object');
  }
  const options = body.options ?? {};
  const format: 'png' | 'avif' | 'jpeg' = options.format ?? 'png';
  const width = options.width ?? 800;
  const height = options.height ?? 800;
  const quality = options.quality;
  const dev = !!options.dev;
  const bench = options.bench;
  const trace = !!options.trace;
  // bench/trace are not gated on `dev`: this port is firewalled, and the only outside path
  // is the backend's `/render/transient` proxy, which requires the CLI token.
  const timeoutMs =
    typeof options.timeoutMs === 'number' && options.timeoutMs > 0
      ? Math.min(options.timeoutMs, (bench ? 60 : 10) * 60 * 1000)
      : undefined;

  if (width < 16 || width > 4096 || height < 16 || height > 4096) {
    return res.status(400).send('width/height must be in [16, 4096]');
  }

  const encode = (raw: Uint8Array): Promise<Buffer> => {
    switch (format) {
      case 'png':
        return sharp(raw).png({ compressionLevel: 8 }).toBuffer();
      case 'avif':
        return sharp(raw).avif({ quality: quality ?? 70, effort: 6 }).toBuffer();
      case 'jpeg':
        return sharp(raw).jpeg({ quality: quality ?? 90, mozjpeg: true }).toBuffer();
    }
  };
  const contentType = format === 'jpeg' ? 'image/jpeg' : `image/${format}`;

  const graphicsQuality = options.graphicsQuality;
  if (graphicsQuality !== undefined && !['low', 'med', 'high'].includes(graphicsQuality)) {
    return res.status(400).send('graphicsQuality must be low, med or high');
  }
  const params = `?render=true${graphicsQuality ? `&quality=${graphicsQuality}` : ''}`;
  const url = (dev ? DEV_TRANSIENT_URL : PROD_TRANSIENT_URL) + params;
  const abortController = new AbortController();
  // Only abort on premature client disconnect — `req.on('close')` fires for normal completion too
  // once the body parser drains the stream, which would cancel before the render even starts.
  res.on('close', () => {
    if (!res.writableEnded) abortController.abort();
  });

  // A bench can run for many minutes; fetch clients (bun, undici) drop a silent connection after
  // ~5 min, so the headers go out now and whitespace keeps the body alive until the JSON lands.
  // Errors then travel in-band as `{ error }`.
  let keepAlive: ReturnType<typeof setInterval> | null = null;
  if (bench) {
    res.writeHead(200, { 'Content-Type': 'application/json' });
    keepAlive = setInterval(() => res.write(' '), 10_000);
  }
  const endBench = (payload: unknown) => {
    clearInterval(keepAlive!);
    res.end(JSON.stringify(payload));
  };

  try {
    const payload = {
      tree,
      metadata,
      materialOverride: options.materialOverride,
      eval: options.eval,
      bench,
    };
    const out = await render(url, abortController, {
      encode,
      width,
      height,
      allowLocalhost: dev,
      timeoutMs,
      bench: !!bench,
      trace,
      beforeNavigate: async page => {
        await page.evaluateOnNewDocument((p: unknown) => {
          (window as any).__transientCompositionPayload = p;
        }, payload);
      },
    });
    if (typeof out === 'object' && !Buffer.isBuffer(out) && 'benchJson' in out) {
      endBench({ bench: JSON.parse(out.benchJson), traceGz: out.traceGz?.toString('base64') ?? null });
    } else if (typeof out === 'object' && !Buffer.isBuffer(out)) {
      res.set('Content-Type', 'application/json');
      res.send(out.evalJson);
    } else {
      res.set('Content-Type', contentType);
      res.send(out);
    }
  } catch (error) {
    console.error('Transient render failed:', error);
    const message = error instanceof Error ? error.message : 'Render failed';
    if (bench) {
      endBench({ error: message });
    } else {
      res.status(500).type('text/plain').send(message);
    }
  }
});

const imageBodyParser = express.raw({ type: 'image/*', limit: '100mb' });

app.post('/thumbnail', imageBodyParser, async (req: Request, res: Response) => {
  if (!req.body || !Buffer.isBuffer(req.body)) {
    return res
      .status(400)
      .send('Invalid image payload. Make sure to set Content-Type to an image type (e.g. image/png).');
  }

  if (Buffer.byteLength(req.body) === 0) {
    return res
      .status(400)
      .send(
        'Invalid or empty image payload. Make sure to set Content-Type to an image type (e.g. image/png).'
      );
  }

  try {
    const imageBuffer = await sharp(req.body)
      .resize(256, 256, {
        fit: 'inside',
        withoutEnlargement: true,
      })
      .avif({ quality: 70, effort: 5 })
      .toBuffer();

    res.set('Content-Type', 'image/avif');
    res.send(imageBuffer);
  } catch (error) {
    console.error('Error processing image for thumbnail:', error);
    res.status(500).send('Error generating thumbnail');
  }
});

app.post('/convert-to-avif', imageBodyParser, async (req: Request, res: Response) => {
  if (Buffer.byteLength(req.body) === 0) {
    return res
      .status(400)
      .send(
        'Invalid or empty image payload. Make sure to set Content-Type to an image type (e.g. image/png).'
      );
  }

  try {
    const avifBuffer = await sharp(req.body).avif({ quality: 85, effort: 7 }).toBuffer();

    res.set('Content-Type', 'image/avif');
    res.send(avifBuffer);
  } catch (error) {
    if (error instanceof Error) {
      console.error('Error converting image to AVIF:', error);
      res.status(500).send(`Error converting image to AVIF: ${error.message}`);
    } else {
      console.error('Error converting image to AVIF:', error);
      res.status(500).send('Error converting image to AVIF');
    }
  }
});

// Puppeteer's own SIGTERM/SIGINT handlers close browsers but keep the process alive, holding the
// port; every browser is on a pipe, so exiting takes them all down.
for (const sig of ['SIGTERM', 'SIGINT'] as const) {
  process.on(sig, () => process.exit(0));
}

app.listen(port, () => {
  console.log(`Screenshot service listening at http://localhost:${port}`);
});
