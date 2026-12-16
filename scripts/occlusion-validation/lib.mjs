import puppeteer from 'puppeteer-core';
import fs from 'node:fs';
export const launch = (W = 1920, H = 1080) =>
  puppeteer.launch({
    executablePath: '/usr/bin/google-chrome-unstable',
    headless: true,
    protocolTimeout: 900e3,
    args: [
      '--headless=new',
      '--use-gl=angle',
      '--use-angle=gl',
      '--ignore-gpu-blocklist',
      '--enable-gpu',
      `--window-size=${W},${H}`,
      '--disable-background-timer-throttling',
      '--disable-renderer-backgrounding',
      '--autoplay-policy=no-user-gesture-required',
    ],
  });
export const open = async (
  b,
  scene,
  { W = 1920, H = 1080, quality = 'high', base = 'http://localhost:4800', extra = '' } = {}
) => {
  const page = await b.newPage();
  await page.setViewport({ width: W, height: H, deviceScaleFactor: 1 });
  page.log = [];
  page.on('pageerror', e => page.log.push(String(e).slice(0, 300)));
  page.on('console', m => m.type() === 'error' && page.log.push(m.text().slice(0, 300)));
  await page.goto(`${base}/${scene}?capture=1&quality=${quality}${extra}`, {
    waitUntil: 'load',
    timeout: 180e3,
  });
  await page.waitForFunction(() => !!window.vizReady, { polling: 100, timeout: 180e3 });
  const err = await Promise.race([
    page.evaluate(() =>
      window.vizReady.then(
        () => null,
        e => String(e?.stack ?? e)
      )
    ),
    new Promise(r => setTimeout(() => r('timeout'), 180e3)),
  ]);
  if (err) throw new Error(scene + ': ' + err.slice(0, 400));
  await page.waitForNetworkIdle({ idleTime: 1000, timeout: 30e3 }).catch(() => {});
  return page;
};
export const inject = async page =>
  page.evaluate(fs.readFileSync(new URL('inpage.js', import.meta.url), 'utf8'));
export const cfg = JSON.parse(
  fs.readFileSync(new URL('../visual-regression/scenes.json', import.meta.url))
).scenes;
