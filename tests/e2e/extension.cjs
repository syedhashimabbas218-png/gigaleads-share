// Loads the unpacked extension, points it at the local app, triggers the launcher and checks
// that the recorder opens in its compact popup layout.   node tests/e2e/extension.cjs
const { chromium } = require('playwright');
const path = require('path');
const os = require('os');
const fs = require('fs');

const APP = process.env.APP_ORIGIN || 'http://app.localhost:3000';
const EXT = path.resolve(__dirname, '../../extension');
fs.mkdirSync('e2e-screenshots', { recursive: true });

(async () => {
  const userDataDir = fs.mkdtempSync(path.join(os.tmpdir(), 'reel-ext-'));
  const ctx = await chromium.launchPersistentContext(userDataDir, {
    channel: 'chromium',
    args: [`--disable-extensions-except=${EXT}`, `--load-extension=${EXT}`, '--use-fake-ui-for-media-stream', '--use-fake-device-for-media-stream'],
  });
  let [sw] = ctx.serviceWorkers();
  if (!sw) sw = await ctx.waitForEvent('serviceworker', { timeout: 15000 });
  const extId = sw.url().split('/')[2];
  console.log('extension loaded:', extId);

  // First run opens Options because no address is set yet.
  const options = await ctx.waitForEvent('page', { predicate: (p) => p.url().includes('options.html'), timeout: 10000 }).catch(() => null);
  console.log(options ? 'PASS  options page opened on install' : 'INFO  options page not auto-opened');
  const opt = options || (await ctx.newPage());
  if (!options) await opt.goto(`chrome-extension://${extId}/options.html`);
  await opt.locator('#url').fill(APP);
  await opt.locator('#save').click();
  await opt.getByText('Saved').waitFor();
  console.log('PASS  address saved in options');

  // Simulate the toolbar click / Alt+Shift+R.
  const popupPromise = ctx.waitForEvent('page', { predicate: (p) => p.url().includes('/record?popup=1'), timeout: 15000 });
  await sw.evaluate(() => openRecorder());
  const popup = await popupPromise;
  await popup.waitForFunction(() => document.documentElement.dataset.recorder === 'ready', null, { timeout: 20000 });
  const compact = await popup.evaluate(() => !document.querySelector('.sidebar') && !!document.querySelector('.popup-page'));
  console.log(`${compact ? 'PASS' : 'FAIL'}  recorder opened in compact popup (${popup.url()})`);
  await popup.setViewportSize({ width: 480, height: 620 });
  await popup.screenshot({ path: process.env.SHOT || 'e2e-screenshots/extension-popup.png' });

  // A second click focuses the same window instead of opening another.
  await sw.evaluate(() => openRecorder());
  await new Promise((r) => setTimeout(r, 1000));
  const count = ctx.pages().filter((p) => p.url().includes('/record?popup=1')).length;
  console.log(`${count === 1 ? 'PASS' : 'FAIL'}  second click reuses the recorder window (${count} open)`);
  await ctx.close();
  process.exit(compact && count === 1 ? 0 : 1);
})().catch((e) => { console.error(e); process.exit(1); });
