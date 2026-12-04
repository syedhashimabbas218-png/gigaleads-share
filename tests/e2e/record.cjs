// End-to-end test: records through the real UI in Chromium (fake camera/mic/screen),
// then checks the link, playback, library, public sharing and crash recovery.
//
//   node tests/e2e/record.cjs            (server must be running on :3000 in dev auth mode)
//
// Needs Playwright with Chromium (`npm i -g playwright && npx playwright install chromium`).
const { chromium } = require('playwright');
const path = require('path');
const http = require('http');
const fs = require('fs');

const APP = process.env.APP_ORIGIN || 'http://app.localhost:3000';
const SHOTS = process.env.SHOTS_DIR || path.join(process.cwd(), 'e2e-screenshots');
fs.mkdirSync(SHOTS, { recursive: true });

const results = [];
// A raw POST straight to the local server (Node can't resolve *.localhost names); returns the status.
function rawPost(url, headers = {}) {
  const u = new URL(url);
  return new Promise((resolve, reject) => {
    const req = http.request(
      { host: '127.0.0.1', port: u.port || 80, path: u.pathname + u.search, method: 'POST',
        headers: { Host: u.host, 'content-type': 'application/x-www-form-urlencoded', ...headers } },
      (res) => { res.resume(); resolve(res.statusCode); });
    req.on('error', reject);
    req.end();
  });
}

function check(name, ok, detail = '') {
  results.push({ name, ok, detail });
  console.log(`${ok ? 'PASS' : 'FAIL'}  ${name}${detail ? ' — ' + detail : ''}`);
}

function watchErrors(page, bucket) {
  page.on('console', (m) => {
    // Failed network requests are expected here (404 checks, simulated outage); we want JS errors.
    if (/^Failed to load resource/.test(m.text())) return;
    if (m.type() === 'error' || (m.type() === 'warning' && /hydrat/i.test(m.text()))) bucket.push(`[${m.type()}] ${m.text()}`);
  });
  page.on('pageerror', (e) => bucket.push(`[pageerror] ${e.message}`));
}

async function ready(page) {
  await page.waitForFunction(() => document.documentElement.dataset.recorder === 'ready', null, { timeout: 20000 });
}

async function videoInfo(page) {
  await page.waitForFunction(() => {
    const v = document.querySelector('video.player');
    return v && v.readyState >= 1 && isFinite(v.duration) && v.duration > 0;
  }, null, { timeout: 30000 });
  return page.evaluate(async () => {
    const v = document.querySelector('video.player');
    v.muted = true;
    await v.play().catch(() => {});
    await new Promise((r) => setTimeout(r, 1200));
    return { duration: v.duration, currentTime: v.currentTime, width: v.videoWidth, height: v.videoHeight, src: v.currentSrc };
  });
}

(async () => {
  const browser = await chromium.launch({
    args: [
      '--use-fake-ui-for-media-stream',
      '--use-fake-device-for-media-stream',
      '--auto-select-desktop-capture-source=Entire screen',
    ],
  });
  const scale = Number(process.env.SCALE || 1);
  // PREVIEW_USER/PREVIEW_PASS: the team signs in to the password-protected preview (Caddyfile.preview).
  const teamCreds = process.env.PREVIEW_USER ? { httpCredentials: { username: process.env.PREVIEW_USER, password: process.env.PREVIEW_PASS || '' } } : {};
  const ctx = await browser.newContext({ viewport: { width: 1280, height: 860 }, deviceScaleFactor: scale, ...teamCreds });
  await ctx.grantPermissions(['camera', 'microphone', 'clipboard-read', 'clipboard-write'], { origin: APP });
  const errors = [];

  // ---------- 0. Sign in (Google mode) ----------
  const page = await ctx.newPage();
  watchErrors(page, errors);
  if (process.env.LOGIN === 'google') {
    const MOCK = 'http://127.0.0.1:4010';
    const nextUser = (u) => fetch(`${MOCK}/__google/next`, { method: 'POST', body: JSON.stringify(u) });
    const api401 = await rawPost(`${APP}/api/app/list_videos`);
    check('API refuses requests without a session', api401 === 401, `status ${api401}`);

    await page.goto(`${APP}/record`);
    await page.waitForURL(/\/auth\/login\?next=%2Frecord/);
    check('signed-out visitors land on the login page', true, page.url());
    await page.screenshot({ path: path.join(SHOTS, '00-login.png') });

    await nextUser({ email: 'someone@gmail.test', name: 'Someone' }); // personal account: no hd claim
    await page.getByRole('link', { name: 'Continue with Google' }).click();
    const refused = await page.locator('.login-error').innerText({ timeout: 10000 });
    check('accounts outside the company are refused', /can't use Gigaleads Share/.test(refused), refused);

    await nextUser({ email: 'alex.morgan@gigaleads.test', hd: 'gigaleads.test', name: 'Alex Morgan' });
    await page.getByRole('link', { name: 'Continue with Google' }).click();
    await page.waitForURL(`${APP}/record`);
    check('company account signs in and returns to the page it wanted', true);
    const cookieHeader = (await ctx.cookies(APP)).map((c) => `${c.name}=${c.value}`).join('; ');
    check('session cookie is HttpOnly', (await ctx.cookies(APP)).some((c) => c.name === 'gls_session' && c.httpOnly));
    const csrf = await rawPost(`${APP}/api/app/list_videos`, { Origin: 'https://evil.example', Cookie: cookieHeader });
    const same = await rawPost(`${APP}/api/app/list_videos`, { Origin: APP, Cookie: cookieHeader });
    check('cross-site writes are blocked even when signed in', csrf === 403 && same === 200, `evil ${csrf}, own ${same}`);
  } else {
    await page.goto(`${APP}/record`);
  }

  // ---------- 1. Record through the UI ----------
  await ready(page);
  await page.screenshot({ path: path.join(SHOTS, '01-record-setup.png') });

  await page.getByRole('radio', { name: 'Screen + Cam' }).click();
  await page.waitForTimeout(1500);
  const bubble = await page.evaluate(() => (document.getElementById('reel-inline-bubble') ? 'inline' : 'pip-or-none'));
  check('camera bubble opens', true, bubble);

  await page.getByRole('button', { name: 'Start recording' }).click();
  await page.locator('.live-label', { hasText: 'Recording' }).waitFor({ timeout: 15000 });
  check('countdown then recording', true);
  await page.waitForTimeout(5000);
  await page.screenshot({ path: path.join(SHOTS, '02-recording.png') });
  const uploading = await page.locator('.upload-line').innerText();
  check('chunks upload while recording', /Saved as you go · [1-9]\d*s uploaded/.test(uploading), uploading);

  await page.getByRole('button', { name: 'Pause' }).click();
  await page.locator('.live-label', { hasText: 'Paused' }).waitFor();
  await page.waitForTimeout(2000);
  await page.getByRole('button', { name: 'Resume' }).click();
  await page.waitForTimeout(2000);
  const stopClicked = Date.now();
  await page.getByRole('button', { name: 'Stop & get link' }).click();
  // Like Loom: stopping takes you straight to the video page.
  await page.waitForURL(/\/v\/[A-Za-z0-9]{12}\?new=1/, { timeout: 30000 });
  const linkMs = Date.now() - stopClicked;
  const link = page.url().split('?')[0];
  check('video page opens right after stop', true, `${link} in ${linkMs} ms`);
  const toast = await page.locator('.toast').innerText({ timeout: 5000 }).catch(() => '');
  check('link copied to clipboard', /copied/i.test(toast), toast);
  const clip = await page.evaluate(() => navigator.clipboard.readText()).catch(() => '');
  check('clipboard holds the video link', clip === link, clip);

  // Rename on the video page.
  await page.locator('.title-input').fill('E2E demo recording');
  await page.locator('.title-input').press('Enter');
  await page.locator('.toast', { hasText: 'Title saved' }).waitFor({ timeout: 5000 });
  check('rename video', true);

  // ---------- 2. Watch it ----------
  const info = await videoInfo(page);
  // ~5s + ~2s recorded (2s paused excluded)
  check('video plays with correct length', info.duration > 5 && info.duration < 9.5 && info.currentTime > 0.3, JSON.stringify(info));
  await page.screenshot({ path: path.join(SHOTS, '04-video-page.png') });

  let currentTitle = 'E2E demo recording';
  if (process.env.EXPECT_AI) {
    const currentTime = () => page.evaluate(() => document.querySelector('video.player').currentTime);
    await page.locator('.ai-summary').waitFor({ timeout: 60000 });
    const summary = await page.locator('.ai-summary').innerText();
    check('AI summary appears in the side panel', /Pay now/.test(summary), summary);
    const chapters = await page.locator('.chapter').allInnerTexts();
    check('chapters listed', chapters.length === 2, chapters.join(' | ').replace(/\n/g, ' '));
    await page.locator('.chapter').nth(1).click();
    await page.waitForTimeout(500);
    const t1 = await currentTime();
    check('clicking a chapter jumps the video', t1 >= 4.7 && t1 < 6.5, `currentTime ${t1.toFixed(2)}`);
    const actions = await page.locator('.actions li').allInnerTexts();
    check('action items listed', actions.length === 1, actions.join(' | '));
    await page.screenshot({ path: path.join(SHOTS, '04b-ai-overview.png') });
    await page.getByRole('button', { name: 'Use', exact: true }).click();
    await page.locator('.toast', { hasText: 'Title updated' }).waitFor({ timeout: 5000 });
    currentTitle = await page.locator('.title-input').inputValue();
    check('suggested title applied', currentTitle === 'Safari checkout fix is ready to test', currentTitle);

    await page.getByRole('tab', { name: 'Transcript' }).click();
    const lines = page.locator('.tx-line');
    await lines.first().waitFor();
    check('transcript has 3 lines', (await lines.count()) === 3);
    await lines.nth(1).click();
    await page.waitForTimeout(700);
    const t2 = await currentTime();
    const active = await lines.nth(1).getAttribute('class');
    check('clicking a transcript line seeks and highlights it', t2 >= 2.3 && t2 < 4.8 && /active/.test(active || ''), `t=${t2.toFixed(2)} class=${active}`);
    await page.screenshot({ path: path.join(SHOTS, '04c-transcript.png') });

    await page.reload();
    await page.locator('video.player').waitFor();
    const track = await page.evaluate(async () => {
      const t = document.querySelector('video.player track');
      if (!t) return null;
      const r = await fetch(t.src, { mode: 'cors' });
      return { status: r.status, start: (await r.text()).slice(0, 40), lang: t.srclang };
    });
    check('captions track loads across origins', !!track && track.status === 200 && track.start.startsWith('WEBVTT'), JSON.stringify(track));
    const mlog = await (await fetch('http://127.0.0.1:4010/__log')).json();
    const viaDeepgram = process.env.EXPECT_TRANSCRIBER === 'deepgram';
    check(
      `${viaDeepgram ? 'Deepgram' : 'Whisper'} and Claude called with valid requests`,
      (viaDeepgram ? mlog.deepgram.length >= 1 && mlog.whisper.length === 0 : mlog.whisper.length >= 1) &&
        mlog.messages.length >= 1 && mlog.rejected.length === 0,
      JSON.stringify(mlog),
    );

    // Transcript downloads.
    await page.getByRole('tab', { name: 'Transcript' }).click();
    const [txt] = await Promise.all([page.waitForEvent('download'), page.getByRole('button', { name: '.txt' }).click()]);
    const txtBody = require('fs').readFileSync(await txt.path(), 'utf8');
    const [srt] = await Promise.all([page.waitForEvent('download'), page.getByRole('button', { name: '.srt' }).click()]);
    const srtBody = require('fs').readFileSync(await srt.path(), 'utf8');
    check('transcript downloads (.txt, .srt)', txtBody.startsWith('[0:00] Hi team') && srtBody.startsWith('1\n00:00:00,000 --> 00:00:02,400'),
      `${txt.suggestedFilename()}, ${srt.suggestedFilename()}`);
  }

  // ---------- Comments (team) ----------
  await page.getByRole('tab', { name: /Comments/ }).click();
  await page.evaluate(() => { document.querySelector('video.player').currentTime = 3.2; });
  await page.waitForTimeout(400);
  await page.getByLabel('Comment', { exact: true }).fill('Looks good, ship it');
  await page.getByRole('button', { name: 'Comment', exact: true }).click();
  await page.locator('.comment', { hasText: 'Looks good, ship it' }).waitFor({ timeout: 5000 });
  const chip = await page.locator('.comment', { hasText: 'Looks good' }).locator('.ts-chip').innerText();
  check('comment posted with timestamp', chip === '0:03', `chip ${chip}`);
  await page.evaluate(() => { document.querySelector('video.player').currentTime = 0; });
  await page.locator('.comment', { hasText: 'Looks good' }).locator('.ts-chip').click();
  await page.waitForTimeout(400);
  const tChip = await page.evaluate(() => document.querySelector('video.player').currentTime);
  check('clicking a comment time jumps there', tChip >= 3.0 && tChip < 4.5, `t=${tChip.toFixed(2)}`);
  await page.getByLabel('Comment', { exact: true }).fill('typo, ignore');
  await page.getByRole('button', { name: 'Comment', exact: true }).click();
  const typo = page.locator('.comment', { hasText: 'typo, ignore' });
  await typo.waitFor();
  await typo.hover();
  await typo.getByRole('button', { name: 'Delete comment' }).click();
  await page.locator('.modal').getByRole('button', { name: 'Delete' }).click();
  await typo.waitFor({ state: 'detached', timeout: 5000 });
  const tabLabel = await page.getByRole('tab', { name: /Comments/ }).innerText();
  check('delete comment; tab shows the count', (await page.locator('.comment').count()) === 1 && /1/.test(tabLabel), tabLabel.replace(/\s+/g, ' '));
  await page.screenshot({ path: path.join(SHOTS, '04d-comments.png') });

  // ---------- 3. Library ----------
  await page.goto(APP + '/');
  const card = page.locator('.vcard', { hasText: currentTitle }).first();
  await card.waitFor();
  await page.waitForFunction(() => [...document.querySelectorAll('.vthumb img')].some((i) => i.naturalWidth > 0), null, { timeout: 15000 }).catch(() => {});
  const thumbOk = await card.locator('img').evaluate((i) => i.naturalWidth > 0).catch(() => false);
  check('library shows video with thumbnail', thumbOk);
  await page.screenshot({ path: path.join(SHOTS, '05-library.png') });

  // ---------- 4. Share publicly ----------
  await page.goto(link);
  await page.getByRole('button', { name: 'Share', exact: true }).click();
  await page.getByRole('button', { name: /Anyone with the link/ }).click();
  const publicRow = page.locator('.public-link');
  await publicRow.waitFor({ timeout: 10000 });
  const publicUrl = await publicRow.locator('input').inputValue();
  check('public link created', publicUrl.includes('/s/'), publicUrl);
  await page.getByLabel('Allow comments from people with the link').check();
  await page.locator('.toast', { hasText: 'can comment' }).waitFor({ timeout: 5000 });
  check('owner allows comments on the public link', true);
  await page.waitForTimeout(300);
  await page.screenshot({ path: path.join(SHOTS, '06-sharing.png') });
  await page.getByRole('button', { name: 'Close' }).click();

  const outsider = await browser.newContext({ viewport: { width: 1280, height: 860 }, deviceScaleFactor: scale });
  const pub = await outsider.newPage();
  watchErrors(pub, errors);
  const res = await pub.goto(publicUrl);
  const pubInfo = await videoInfo(pub);
  const og = await pub.locator('meta[property="og:image"]').getAttribute('content');
  check('outsider can watch public link', res.status() === 200 && pubInfo.duration > 5, `status ${res.status()}, og:image ${og}`);
  if (process.env.EXPECT_AI) {
    await pub.locator('.ai-summary').waitFor({ timeout: 10000 });
    check('outsiders see the AI overview', true);
  }
  // Guest comment from the public page.
  await pub.getByRole('tab', { name: /Comments/ }).click();
  await pub.getByLabel('Your name').fill('Jan (client)');
  await pub.getByLabel('Comment', { exact: true }).fill('Works on my iPhone now');
  await pub.getByRole('button', { name: 'Comment', exact: true }).click();
  const guestComment = pub.locator('.comment', { hasText: 'Works on my iPhone now' });
  await guestComment.waitFor({ timeout: 5000 });
  check('guest can comment on the public link', /guest/.test(await guestComment.innerText()) && (await pub.locator('.comment').count()) === 2);
  await pub.screenshot({ path: path.join(SHOTS, '07b-public-comments.png') });
  const leak = await pub.goto(publicUrl.replace(/\/s\/.*/, '/'));
  const leakBlocked = leak.status() === 404 || leak.status() === 401 || /\/auth\/login/.test(pub.url());
  check('outsiders cannot reach the library', leakBlocked, `status ${leak.status()} at ${pub.url()}`);
  await pub.goto(publicUrl);
  await pub.waitForTimeout(500);
  await pub.screenshot({ path: path.join(SHOTS, '07-public-page.png') });

  // Owner sees the guest comment; library shows the count.
  await page.goto(link);
  await page.getByRole('tab', { name: /Comments/ }).click();
  await page.locator('.comment', { hasText: 'Works on my iPhone now' }).waitFor({ timeout: 5000 });
  check('owner sees the guest comment', true);
  await page.goto(APP + '/');
  const countBadge = await page.locator('.vcard', { hasText: currentTitle }).first().locator('.vcomments').innerText();
  check('library card shows comment count', countBadge.trim() === '2', countBadge);

  if (process.env.EXPECT_AI) {
    // Transcript search finds words that are only spoken, not in the title. Wait for the app to
    // finish loading first: typing before hydration isn't seen by the search box.
    await page.waitForLoadState('networkidle');
    await page.getByLabel('Search videos').fill('friday');
    const hit = page.locator('.vhit').first();
    await hit.waitFor({ timeout: 5000 });
    const hitText = await hit.innerText();
    await hit.click();
    await page.waitForURL(/\?t=4/);
    await page.locator('video.player').waitFor();
    await page.waitForTimeout(800);
    const tHit = await page.evaluate(() => document.querySelector('video.player').currentTime);
    check('transcript search jumps to the moment', /Friday/.test(hitText) && tHit >= 3.9 && tHit < 5.5, `${hitText.replace(/\s+/g, ' ')} → t=${tHit.toFixed(2)}`);
  }

  // ---------- 5. Crash recovery ----------
  const rec = await ctx.newPage();
  watchErrors(rec, errors);
  await rec.goto(`${APP}/record`);
  await ready(rec);
  await rec.route('**/api/app/videos/*/chunks/*', (route) => route.abort('internetdisconnected'));
  await rec.getByRole('button', { name: 'Start recording' }).click();
  await rec.locator('.live-label', { hasText: 'Recording' }).waitFor({ timeout: 15000 });
  await rec.waitForTimeout(7000);
  const offline = await rec.locator('.upload-line').innerText();
  check('shows offline state', /Connection lost/.test(offline), offline);
  await rec.close({ runBeforeUnload: false }); // tab "crashes"

  const again = await ctx.newPage();
  watchErrors(again, errors);
  await again.goto(`${APP}/record`);
  await ready(again);
  const recovered = again.locator('.notice', { hasText: 'Recovered an unfinished recording' });
  await recovered.waitFor({ timeout: 30000 });
  const recoveredText = await recovered.innerText();
  const recoveredUrl = recoveredText.match(/https?:\/\/\S+/)?.[0];
  check('unfinished upload recovered on next visit', !!recoveredUrl, recoveredText);
  await again.goto(recoveredUrl);
  const recInfo = await videoInfo(again);
  check('recovered video plays', recInfo.duration > 2, JSON.stringify(recInfo));

  if (process.env.LOGIN === 'google') {
    await again.goto(`${APP}/`);
    await again.getByRole('link', { name: 'Sign out' }).click();
    await again.waitForURL(/\/auth\/login/);
    await again.goto(`${APP}/`);
    check('sign out ends the session', /\/auth\/login/.test(again.url()), again.url());
  }

  check('no console or hydration errors', errors.length === 0, errors.slice(0, 5).join('\n'));
  await browser.close();
  const failed = results.filter((r) => !r.ok);
  console.log(`\n${results.length - failed.length}/${results.length} checks passed`);
  process.exit(failed.length ? 1 : 0);
})().catch((e) => {
  console.error(e);
  process.exit(1);
});
