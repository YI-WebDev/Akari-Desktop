// End-to-end test of the real app in WebView2 (Windows only).
// Starts the debug build with remote debugging and drives Akari's own UI
// through Playwright's connectOverCDP (https://playwright.dev/docs/webview2).
//
// Phase 1 goal: the same UI as the extension appears in the window, and you can
// create a vault, lock, unlock, add, edit and delete an item.

import { test, before, after } from 'node:test';
import assert from 'node:assert/strict';
import { execFileSync, spawn } from 'node:child_process';
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { chromium } from 'playwright';

const root = resolve(dirname(fileURLToPath(import.meta.url)), '..', '..');
const exe = join(root, 'target', 'debug', 'akari-desktop.exe');
const PORT = 9300 + Math.floor(Math.random() * 500);
const MASTER = 'phase one e2e master password';

let app;
let browser;
let page;
let userData;
const problems = [];

async function connect() {
  const deadline = Date.now() + 60000;
  let last;
  while (Date.now() < deadline) {
    try {
      return await chromium.connectOverCDP(`http://127.0.0.1:${PORT}`);
    } catch (e) {
      last = e;
      await new Promise((r) => setTimeout(r, 500));
    }
  }
  throw last;
}

before(async () => {
  if (process.platform !== 'win32') throw new Error('WebView2 E2E runs on Windows only');
  execFileSync(process.execPath, [join(root, 'scripts', 'build-frontend.mjs'), '--allow-dirty'], { stdio: 'inherit' });
  execFileSync('cargo', ['build', '-p', 'akari-desktop'], { cwd: root, stdio: 'inherit' });

  userData = mkdtempSync(join(tmpdir(), 'akari-e2e-'));
  app = spawn(exe, [], {
    env: {
      ...process.env,
      WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: `--remote-debugging-port=${PORT}`,
      WEBVIEW2_USER_DATA_FOLDER: userData,
    },
    stdio: 'ignore',
  });
  browser = await connect();
  const deadline = Date.now() + 30000;
  while (!page && Date.now() < deadline) {
    page = browser.contexts().flatMap((c) => c.pages()).find((p) => p.url().includes('/src/popup/popup.html'));
    if (!page) await new Promise((r) => setTimeout(r, 250));
  }
  assert.ok(page, 'the popup page is open in the main window');

  // Log.enable / Runtime.enable replay what the page logged before we attached,
  // so the first load is covered without reloading (a reload aborts in-flight IPC).
  const cdp = await page.context().newCDPSession(page);
  const note = (where, level, text, url = '') => {
    // Chromium asks for /favicon.ico on its own; Tauri answers a missing asset with 500.
    if (/\/favicon\.ico$/.test(url)) return;
    if (level === 'error' || /IPC custom protocol failed|Content Security Policy|Refused to/i.test(text)) {
      problems.push(`${where} ${level}: ${text} ${url}`.trim());
    }
  };
  cdp.on('Log.entryAdded', ({ entry }) => note('log', entry.level, entry.text, entry.url));
  cdp.on('Runtime.consoleAPICalled', (e) => note('console', e.type, e.args.map((a) => a.value ?? a.description ?? '').join(' ')));
  cdp.on('Runtime.exceptionThrown', (e) => problems.push(`exception: ${e.exceptionDetails.exception?.description ?? e.exceptionDetails.text}`));
  await cdp.send('Log.enable');
  await cdp.send('Runtime.enable');
});

after(async () => {
  try { await browser?.close(); } catch { }
  if (app?.pid) {
    try { execFileSync('taskkill', ['/PID', String(app.pid), '/T', '/F'], { stdio: 'ignore' }); } catch { }
  }
  if (userData) rmSync(userData, { recursive: true, force: true, maxRetries: 10, retryDelay: 300 });
});

test('the page is a secure context on https://tauri.localhost with WebCrypto', async () => {
  const info = await page.evaluate(() => ({
    origin: location.origin,
    secure: isSecureContext,
    subtle: typeof crypto?.subtle?.deriveKey === 'function',
    tauriGlobal: typeof window.__TAURI__,
  }));
  assert.deepEqual(info, { origin: 'https://tauri.localhost', secure: true, subtle: true, tauriGlobal: 'undefined' });
});

test('create, add, edit, lock, unlock and delete through the UI', async () => {
  await page.waitForSelector('#gate.on[data-mode="setup"]', { timeout: 30000 });
  await page.fill('#setupPw', MASTER);
  await page.fill('#setupPw2', MASTER);
  await page.click('#setupSubmit');
  await page.waitForSelector('#app[data-phase="main"]', { timeout: 30000 });
  await page.waitForSelector('#gate:not(.on)', { state: 'attached' });

  // Add
  await page.click('#plusBtn');
  await page.click('#newLogin');
  await page.fill('#edTitle', 'example.com');
  await page.fill('#edUrl', 'https://example.com/login');
  await page.fill('#edUser', 'alice@example.com');
  await page.fill('#edPw', 'a-long-enough-passphrase-1');
  await page.click('.ed-foot .btn-primary');
  await page.waitForSelector('#editor[hidden]', { state: 'attached' });
  assert.equal(await page.locator('.row').count(), 1);

  // Edit
  await page.click('.d-head .ibtn[title="編集"]');
  await page.waitForSelector('#edTitle:focus');
  await page.fill('#edTitle', 'Renamed');
  await page.click('.ed-foot .btn-primary');
  await page.waitForSelector('#editor[hidden]', { state: 'attached' });
  await page.waitForFunction(() => document.querySelector('.row')?.textContent.includes('Renamed'));

  // Lock
  await page.click('#lockBtn');
  await page.waitForSelector('#gate.on[data-mode="lock"]');
  assert.equal(await page.locator('.row').count(), 0, 'the list is cleared on lock');

  // Unlock (wrong password first)
  await page.fill('#lockInput', 'not the password');
  await page.press('#lockInput', 'Enter');
  await page.waitForSelector('#lockStatus.err', { timeout: 30000 });
  await page.fill('#lockInput', MASTER);
  await page.press('#lockInput', 'Enter');
  await page.waitForSelector('#app[data-phase="main"] .row', { timeout: 30000 });
  assert.match(await page.locator('.row').first().textContent(), /Renamed/);

  // Delete
  await page.click('.d-head .ibtn[title="編集"]');
  await page.waitForSelector('#edTitle:focus');
  await page.click('.ed-foot .btn-text.danger');
  await page.click('.ed-foot button:has-text("削除する")');
  await page.waitForFunction(() => document.querySelectorAll('.row').length === 0);
});

test('the window follows its size: 960x640 by default, list column 306px', async () => {
  const size = await page.evaluate(() => ({
    w: innerWidth,
    h: innerHeight,
    app: document.getElementById('app').getBoundingClientRect().width,
    list: document.querySelector('.col-list').getBoundingClientRect().width,
  }));
  assert.equal(size.w, 960);
  assert.equal(size.h, 640);
  assert.equal(size.app, 960);
  assert.equal(Math.round(size.list), 306);
});

test('at 680x480, desktop.css changes nothing: every element keeps its box (main and lock screens)', async () => {
  const cdp = await page.context().newCDPSession(page);
  await cdp.send('Emulation.setDeviceMetricsOverride', { width: 680, height: 480, deviceScaleFactor: 0, mobile: false });
  const setDesktopCss = (on) => page.evaluate((on) => { document.querySelector('link[href$="desktop/desktop.css"]').disabled = !on; }, on);
  // Element boxes, leaving out anything that is animating (e.g. the lock screen's scan line).
  const boxes = () => page.evaluate(() => [...document.querySelectorAll('body *')]
    .filter((el) => getComputedStyle(el).animationName === 'none' && !el.getAnimations().length)
    .map((el) => {
      const r = el.getBoundingClientRect();
      return `${el.tagName}#${el.id}.${el.className?.baseVal ?? el.className} ${[r.x, r.y, r.width, r.height].map((v) => Math.round(v * 10) / 10).join(',')}`;
    }));
  const compare = async (what) => {
    // A toast from an earlier step would move between the two measurements.
    await page.waitForSelector('#toast:not(.on)', { state: 'attached', timeout: 15000 });
    await page.waitForTimeout(400);
    await setDesktopCss(true);
    await page.waitForTimeout(300);
    const withCss = await boxes();
    await setDesktopCss(false);
    await page.waitForTimeout(300);
    const without = await boxes();
    await setDesktopCss(true);
    assert.ok(withCss.length > 20, `${what}: measured the page`);
    assert.deepEqual(withCss, without, `${what}: desktop.css moved something at 680x480`);
  };
  try {
    assert.equal(await page.evaluate(() => innerWidth), 680);
    assert.equal(Math.round(await page.evaluate(() => document.querySelector('.col-list').getBoundingClientRect().width)), 264);
    await compare('main screen');
    await page.click('#lockBtn');
    await page.waitForSelector('#gate.on[data-mode="lock"]');
    await page.waitForTimeout(300);
    await compare('lock screen');
  } finally {
    await cdp.send('Emulation.clearDeviceMetricsOverride');
  }
  await page.fill('#lockInput', MASTER);
  await page.press('#lockInput', 'Enter');
  await page.waitForSelector('#app[data-phase="main"]', { timeout: 30000 });
});

test('browser shortcuts are off: a real F5 does not reload the page', async (t) => {
  const ps = (cmd) => execFileSync('powershell', ['-NoProfile', '-Command', cmd], { encoding: 'utf8' }).trim();
  await page.evaluate(() => { window.__notReloaded = true; });
  const result = ps(`Add-Type -AssemblyName System.Windows.Forms; Add-Type -Name W -Namespace U -MemberDefinition '[DllImport("user32.dll")] public static extern bool SetForegroundWindow(System.IntPtr h); [DllImport("user32.dll")] public static extern System.IntPtr GetForegroundWindow();';
    $h = (Get-Process -Id ${app.pid}).MainWindowHandle; [U.W]::SetForegroundWindow($h) | Out-Null; Start-Sleep -Milliseconds 400;
    if ([U.W]::GetForegroundWindow() -ne $h) { 'not-foreground' } else { [System.Windows.Forms.SendKeys]::SendWait('{F5}'); Start-Sleep -Milliseconds 1500; 'sent' }`);
  if (result !== 'sent') {
    t.skip('could not bring the Akari window to the front (Windows foreground lock)');
    return;
  }
  assert.equal(await page.evaluate(() => window.__notReloaded === true), true, 'F5 reloaded the page');
});

test('the clipboard is cleared even when the Akari window is not focused', async () => {
  const ps = (cmd) => execFileSync('powershell', ['-NoProfile', '-Command', cmd], { encoding: 'utf8' }).trim();
  ps("Set-Clipboard -Value 'akari-e2e-clipboard-marker'");
  assert.equal(ps('Get-Clipboard'), 'akari-e2e-clipboard-marker');
  // Show the page's real focus state (Playwright emulates focus by default),
  // then minimize the window so the document is not focused.
  const cdp = await page.context().newCDPSession(page);
  await cdp.send('Emulation.setFocusEmulationEnabled', { enabled: false });
  ps(`Add-Type -Name W -Namespace U -MemberDefinition '[DllImport("user32.dll")] public static extern bool ShowWindow(System.IntPtr h, int c);'; [U.W]::ShowWindow((Get-Process -Id ${app.pid}).MainWindowHandle, 6) | Out-Null`);
  await new Promise((r) => setTimeout(r, 500));
  assert.equal(await page.evaluate(() => document.hasFocus()), false, 'the document has lost focus');
  const res = await page.evaluate(() => chrome.runtime.sendMessage({ type: 'clipboard/scheduleClear', seconds: 1 }));
  assert.equal(res.ok, true, JSON.stringify(res));
  await new Promise((r) => setTimeout(r, 2500));
  assert.equal(ps('Get-Clipboard'), '', 'Rust cleared the clipboard');
});

test('no CSP violations, console errors, exceptions or IPC fallbacks', () => {
  assert.deepEqual(problems, []);
});
