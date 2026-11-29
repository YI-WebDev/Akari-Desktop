// End-to-end test of the real app in WebView2 (Windows only).
// Starts the debug build with remote debugging and drives Akari's own UI
// through Playwright's connectOverCDP (https://playwright.dev/docs/webview2).
//
// The debug build reads AKARI_DESKTOP_DATA_DIR, so the vault, keep.bin and the
// window state go to a temporary folder, never to the real %APPDATA%\Akari.
// Akari's language is pinned to Japanese by a pre-seeded settings.json, so the
// Japanese button labels below work on an English Windows too (finding C-3).
// The test needs no other Akari Desktop running (single instance).
//
// Quiet by default (run through scripts/e2e.mjs): the debug build reads
// AKARI_DESKTOP_E2E_QUIET and opens its window off-screen, unfocused and
// without a taskbar button; window actions never activate it. The F5 test
// (needs a real foreground window) and the save-dialog test (the modal dialog
// always takes the foreground) only run with AKARI_E2E_VISIBLE=1
// (`npm run e2e:visible`). The tests use the real clipboard and put the
// clipboard text back at the end.

import { test, before, after } from 'node:test';
import assert from 'node:assert/strict';
import { execFile, execFileSync, spawn } from 'node:child_process';
import { promisify } from 'node:util';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { basename, dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { chromium } from 'playwright';

const root = resolve(dirname(fileURLToPath(import.meta.url)), '..', '..');
const exe = join(root, 'target', 'debug', 'akari-desktop.exe');
const PORT = 9300 + Math.floor(Math.random() * 500);
const MASTER = 'phase one e2e master password';

const work = mkdtempSync(join(tmpdir(), 'akari-e2e-'));
const dataDir = join(work, 'data');
const restoreDir = join(work, 'data-restore');
const userData = join(work, 'webview');

let app;
let browser;
let page;
const problems = [];

const VISIBLE = process.env.AKARI_E2E_VISIBLE === '1';
let savedClipboard = null;

const ps = (cmd) => execFileSync('powershell', ['-NoProfile', '-Command', cmd], { encoding: 'utf8' }).trim();
/** Minimize, restore, resize, close or (visible mode) bring the app window forward. */
const appWindow = (action, ...args) => execFileSync('powershell', ['-NoProfile', '-ExecutionPolicy', 'Bypass', '-File',
  join(root, 'tests', 'e2e', 'app-window.ps1'), '-ProcessId', String(app.pid), '-Action', action, ...args], { encoding: 'utf8' }).trim();
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const send = (msg) => page.evaluate((m) => chrome.runtime.sendMessage(m), msg);
/** The vault is still unlocked (an earlier step must not have locked it). */
async function assertUnlocked(where) {
  const st = await send({ type: 'vault/status' });
  assert.deepEqual(st?.data, { initialized: true, locked: false }, `${where}: ${JSON.stringify(st)}`);
}
const invoke = (cmd, args) => page.evaluate(([c, a]) => window.__TAURI_INTERNALS__.invoke(c, a), [cmd, args]);

/** settings.json in the store's envelope, so Akari starts in Japanese. */
function seedSettings(dir) {
  mkdirSync(dir, { recursive: true });
  writeFileSync(join(dir, 'settings.json'), JSON.stringify({ rev: 1, value: { language: 'ja' } }));
}

async function connect() {
  const deadline = Date.now() + 60000;
  let last;
  while (Date.now() < deadline) {
    try {
      return await chromium.connectOverCDP(`http://127.0.0.1:${PORT}`);
    } catch (e) {
      last = e;
      await sleep(500);
    }
  }
  throw last;
}

const env = (dir) => {
  const e = {
    ...process.env,
    // Off-screen windows count as occluded; keep the page running as if visible.
    WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: `--remote-debugging-port=${PORT}`
      + (VISIBLE ? '' : ' --disable-features=CalculateNativeWinOcclusion --disable-backgrounding-occluded-windows --disable-renderer-backgrounding'),
    WEBVIEW2_USER_DATA_FOLDER: userData,
    AKARI_DESKTOP_DATA_DIR: dir,
  };
  // Not passed at all in visible mode (also drop one inherited from the shell).
  delete e.AKARI_DESKTOP_E2E_QUIET;
  if (!VISIBLE) e.AKARI_DESKTOP_E2E_QUIET = '1';
  return e;
};

async function launch(dir, pathPart = '/src/popup/popup.html') {
  app = spawn(exe, [], { env: env(dir), stdio: 'ignore' });
  browser = await connect();
  page = null;
  const deadline = Date.now() + 30000;
  while (!page && Date.now() < deadline) {
    page = browser.contexts().flatMap((c) => c.pages()).find((p) => p.url().includes(pathPart));
    if (!page) await sleep(250);
  }
  assert.ok(page, `the page ${pathPart} is open in the main window`);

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
}

function waitForExit(child, ms) {
  return new Promise((resolveExit) => {
    if (child.exitCode !== null) return resolveExit(child.exitCode);
    const timer = setTimeout(() => resolveExit(null), ms);
    child.once('exit', (code) => { clearTimeout(timer); resolveExit(code); });
  });
}

/** Closes the window like a user does (WM_CLOSE), so the app exits normally. */
async function closeGracefully() {
  try { await browser?.close(); } catch { }
  assert.equal(appWindow('close'), 'ok', 'found the window to close');
  const code = await waitForExit(app, 15000);
  assert.notEqual(code, null, 'the app exited after its window was closed');
}

function kill() {
  if (app?.pid && app.exitCode === null) {
    try { execFileSync('taskkill', ['/PID', String(app.pid), '/T', '/F'], { stdio: 'ignore' }); } catch { }
  }
}

before(async () => {
  if (process.platform !== 'win32') throw new Error('WebView2 E2E runs on Windows only');
  execFileSync(process.execPath, [join(root, 'scripts', 'build-frontend.mjs'), '--allow-dirty'], { stdio: 'inherit' });
  execFileSync('cargo', ['build', '-p', 'akari-desktop'], { cwd: root, stdio: 'inherit' });
  // Text only: an image or files on the clipboard cannot be put back.
  try { savedClipboard = ps('Get-Clipboard -Raw'); } catch { savedClipboard = null; }
  seedSettings(dataDir);
  await launch(dataDir);
});

after(async () => {
  try { await browser?.close(); } catch { }
  kill();
  if (savedClipboard) {
    try {
      execFileSync('powershell', ['-NoProfile', '-Command', 'Set-Clipboard -Value $env:AKARI_E2E_CLIPBOARD'],
        { env: { ...process.env, AKARI_E2E_CLIPBOARD: savedClipboard }, stdio: 'ignore' });
    } catch { }
  }
  rmSync(work, { recursive: true, force: true, maxRetries: 10, retryDelay: 300 });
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
  assert.equal(await page.locator('#gate button:has-text("Akari のバックアップから始める")').isVisible(), false,
    'the backup entry belongs to the setup screen only');

  // Unlock (wrong password first)
  await page.fill('#lockInput', 'not the password');
  await page.press('#lockInput', 'Enter');
  await page.waitForSelector('#lockStatus.err', { timeout: 30000 });
  await page.fill('#lockInput', MASTER);
  await page.press('#lockInput', 'Enter');
  await page.waitForSelector('#app[data-phase="main"] .row', { timeout: 30000 });
  assert.match(await page.locator('.row').first().textContent(), /Renamed/);

  // Delete, then add one item that stays for the restart and restore tests.
  await page.click('.d-head .ibtn[title="編集"]');
  await page.waitForSelector('#edTitle:focus');
  await page.click('.ed-foot .btn-text.danger');
  await page.click('.ed-foot button:has-text("削除する")');
  await page.waitForFunction(() => document.querySelectorAll('.row').length === 0);
  const kept = await send({ type: 'vault/saveItem', item: { type: 'login', title: 'Kept', username: 'bob', password: 'kept-password-1', url: 'https://kept.example', vault: 'personal' } });
  assert.equal(kept.ok, true, JSON.stringify(kept));
});

test('the vault is stored on disk as envelopes under the data folder', () => {
  const vault = JSON.parse(readFileSync(join(dataDir, 'vault.json'), 'utf8'));
  assert.deepEqual(Object.keys(vault).sort(), ['rev', 'value']);
  assert.ok(Number.isInteger(vault.rev) && vault.rev >= 2, `rev ${vault.rev}`);
  assert.deepEqual(Object.keys(vault.value).sort(), ['data', 'kdf', 'version', 'wrappedKey']);
  assert.ok(!readFileSync(join(dataDir, 'vault.json'), 'utf8').includes('kept-password-1'), 'only ciphertext');
  assert.ok(existsSync(join(dataDir, 'backup.json')));
  assert.equal(JSON.parse(readFileSync(join(dataDir, 'settings.json'), 'utf8')).value.language, 'ja');
  assert.deepEqual(readdirSync(dataDir).filter((f) => f.includes('.tmp-')), [], 'no temporary files left');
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

test('browser shortcuts are off: a real F5 does not reload the page', { skip: VISIBLE ? false : 'quiet mode: needs the window in front (npm run e2e:visible)' }, async (t) => {
  await page.evaluate(() => { window.__notReloaded = true; });
  if (appWindow('front') !== 'ok') {
    t.skip('could not bring the Akari window to the front (Windows foreground lock)');
    return;
  }
  ps("Add-Type -AssemblyName System.Windows.Forms; [System.Windows.Forms.SendKeys]::SendWait('{F5}')");
  await sleep(1500);
  assert.equal(await page.evaluate(() => window.__notReloaded === true), true, 'F5 reloaded the page');
});

test('a secret copy carries the clipboard-history exclusion formats; a plain one does not', async () => {
  const formats = () => ps('Add-Type -AssemblyName System.Windows.Forms; [System.Windows.Forms.Clipboard]::GetDataObject().GetFormats() -join ","').split(',');
  await invoke('clipboard_copy', { text: 'akari-e2e-secret', secret: true, clearSeconds: 0 });
  assert.equal(ps('Get-Clipboard'), 'akari-e2e-secret');
  const secret = formats();
  for (const f of ['ExcludeClipboardContentFromMonitorProcessing', 'CanIncludeInClipboardHistory', 'CanUploadToCloudClipboard']) {
    assert.ok(secret.includes(f), `${f} in ${secret}`);
  }
  await invoke('clipboard_copy', { text: 'akari-e2e-user', secret: false, clearSeconds: 0 });
  assert.ok(!formats().includes('ExcludeClipboardContentFromMonitorProcessing'));
  await assertUnlocked('after clipboard_copy');
});

test('the clipboard is cleared even when the Akari window is not focused', async () => {
  // The popup's own order (state.js copyText): platform.copy, then clipboard/scheduleClear.
  await page.evaluate(() => globalThis.__akariPlatform.copy('akari-e2e-clipboard-marker', { secret: true }));
  assert.equal(ps('Get-Clipboard'), 'akari-e2e-clipboard-marker');
  // Show the page's real focus state (Playwright emulates focus by default),
  // then minimize the window so the document is not focused.
  // Quiet mode minimizes without activating anything; WebView2 then keeps its
  // internal focus, so only the visible mode can check that focus was lost.
  // The clear itself runs in Rust and does not depend on focus either way.
  const cdp = await page.context().newCDPSession(page);
  await cdp.send('Emulation.setFocusEmulationEnabled', { enabled: false });
  assert.equal(appWindow(VISIBLE ? 'minimize-deactivate' : 'minimize'), 'ok');
  try {
    if (VISIBLE) {
      // Minimizing takes effect asynchronously; wait for the page to see it.
      let focused = true;
      for (let i = 0; i < 30 && focused; i++) {
        await sleep(100);
        focused = await page.evaluate(() => document.hasFocus());
      }
      assert.equal(focused, false, 'the document has lost focus');
    }
    const res = await send({ type: 'clipboard/scheduleClear', seconds: 1 });
    assert.equal(res.ok, true, JSON.stringify(res));
    await sleep(2500);
    assert.equal(ps('Get-Clipboard'), '', 'Rust cleared the clipboard');
  } finally {
    appWindow(VISIBLE ? 'restore-activate' : 'restore');
    await cdp.send('Emulation.setFocusEmulationEnabled', { enabled: true });
  }
  await assertUnlocked('after minimizing and restoring the window');
});

test('the clipboard is not cleared once something else replaced Akari\'s value', async () => {
  await invoke('clipboard_copy', { text: 'akari-e2e-own', secret: true, clearSeconds: 1 });
  ps("Set-Clipboard -Value 'copied by someone else'");
  await sleep(2500);
  assert.equal(ps('Get-Clipboard'), 'copied by someone else');
  await assertUnlocked('after a clipboard alarm');
});

// The modal save dialog always opens on screen and takes the foreground, so the quiet mode leaves it out.
test('save_file shows the native dialog and writes where the user chose', { skip: VISIBLE ? false : 'quiet mode: the save dialog takes the foreground (npm run e2e:visible)' }, async () => {
  // Asynchronous on purpose: a synchronous child process would block Node's
  // event loop, and the page.evaluate that opens the dialog would not be sent.
  const dialog = async (...args) => (await promisify(execFile)('powershell', ['-NoProfile', '-ExecutionPolicy', 'Bypass', '-File',
    join(root, 'tests', 'e2e', 'fill-save-dialog.ps1'), '-ProcessId', String(app.pid), ...args], { encoding: 'utf8' })).stdout.trim();
  const withTimeout = (p, ms) => Promise.race([p, sleep(ms).then(() => 'timeout')]);

  /** Opens the dialog from the page, runs `drive`, and never leaves the dialog open. */
  async function withDialog(contents, drive) {
    let settled = false;
    const pending = page.evaluate((c) => globalThis.__akariPlatform.saveFile('akari-backup-e2e.json', new Blob([c], { type: 'application/json' })), contents);
    pending.then(() => { settled = true; }, () => { settled = true; });
    try {
      return await drive(pending, () => settled);
    } finally {
      if (!settled) await dialog('-Close').catch(() => {});
      await withTimeout(pending.catch(() => {}), 5000);
    }
  }

  // Cancel: the page learns that nothing was saved.
  await withDialog('{"e2e":true}', async (pending, isSettled) => {
    const closed = await dialog('-Close');
    if (closed !== 'closed') {
      const early = isSettled() ? await pending.then((v) => `resolved ${v}`, (e) => `rejected ${e?.message}`) : 'still pending';
      assert.fail(`the save dialog was not found (${closed}); saveFile ${early}`);
    }
    assert.equal(await withTimeout(pending, 10000), false, 'cancelled');
  });

  // Save: the bytes land at the path chosen in the dialog.
  const target = join(work, 'saved ~+ backup.json');
  await withDialog('{"e2e":true}', async (pending) => {
    assert.equal(await dialog('-Path', target), 'saved', 'the file-name field was filled');
    assert.equal(await withTimeout(pending, 10000), true, 'saved');
  });
  assert.equal(readFileSync(target, 'utf8'), '{"e2e":true}');
  assert.deepEqual(readdirSync(work).filter((f) => f.includes('.tmp-')), [], 'no temporary file left next to it');
  await assertUnlocked('after the save dialog');
});

test('a second launch exits and leaves the first instance running', async () => {
  const second = spawn(exe, [], { env: { ...env(dataDir), WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: '' }, stdio: 'ignore' });
  const code = await waitForExit(second, 20000);
  if (code === null) second.kill();
  assert.equal(code, 0, 'the second process ended by itself');
  assert.equal(app.exitCode, null, 'the first one is still running');
  assert.equal(await page.evaluate(() => 1 + 1), 2, 'and its page still answers');
  await assertUnlocked('after a second launch');
});

test('"never lock" and the window size survive a restart (keep.bin, window state)', async () => {
  const res = await send({ type: 'settings/set', patch: { autoLockMinutes: -1 }, masterPassword: MASTER });
  assert.equal(res.ok, true, JSON.stringify(res));
  assert.ok(existsSync(join(dataDir, 'keep.bin')), 'keep.bin written');
  assert.ok(!readFileSync(join(dataDir, 'keep.bin')).includes(Buffer.from('dek')), 'DPAPI blob, not JSON');
  assert.equal(appWindow('resize', '-Width', '1100', '-Height', '760'), 'ok');
  await sleep(500);
  const before = await page.evaluate(() => [innerWidth, innerHeight]);
  assert.notDeepEqual(before, [960, 640]);

  await closeGracefully();
  assert.ok(existsSync(join(dataDir, 'window-state.json')), 'window state saved on close');
  await launch(dataDir);
  await page.waitForSelector('#app[data-phase="main"] .row', { timeout: 30000 });
  assert.match(await page.locator('.row').first().textContent(), /Kept/, 'opened without the master password');
  assert.deepEqual(await page.evaluate(() => [innerWidth, innerHeight]), before, 'same size as before the restart');

  // Back to a normal auto-lock: keep.bin goes away on lock.
  assert.equal((await send({ type: 'settings/set', patch: { autoLockMinutes: 15 } })).ok, true);
  assert.equal((await send({ type: 'vault/lock' })).ok, true);
  assert.ok(!existsSync(join(dataDir, 'keep.bin')), 'keep.bin removed on lock');
});

test('desktop wording (Akari U2) and the Desktop page in the settings sheet (U1 settingsPage)', async () => {
  await page.waitForSelector('#gate.on[data-mode="lock"]', { timeout: 30000 });
  assert.match(await page.locator('#gateVersion').textContent(), /暗号化して、この PC の中だけに保存します$/);
  await page.fill('#lockInput', MASTER);
  await page.press('#lockInput', 'Enter');
  await page.waitForSelector('#app[data-phase="main"] .row', { timeout: 30000 });

  await page.click('#menuBtn');
  await page.click('#openSettings');
  await page.waitForSelector('#setSheet.open');
  assert.match(await page.locator('#setVersion').textContent(), /この PC の中だけに保存します$/);
  assert.equal(await page.locator('#setSheet .chips[data-setting="autoLockMinutes"] [data-value="0"]').textContent(), 'アプリを終了したとき');
  assert.ok(await page.locator('#setFillHead').isHidden(), 'the default email setting is hidden');
  const row = page.locator('#hostOpen');
  assert.equal(await row.locator('.sc-name').textContent(), 'デスクトップ');
  await row.click();
  await page.waitForSelector('#hostPage .set-group', { timeout: 15000 });
  assert.equal(await page.locator('#setTitle').textContent(), 'デスクトップ');
  assert.equal(await page.locator('#hostPage .set-group').count(), 3);
  assert.equal(await page.locator('#hostPage .kbd').textContent(), '未設定');
  const fill = page.locator('#hostPage .chips').first();
  assert.equal(await fill.locator('[aria-checked="true"]').textContent(), 'オン');
  await fill.locator('button', { hasText: 'オフ' }).click();
  await page.waitForFunction(() => document.querySelector('#hostPage .chips [aria-checked="true"]')?.textContent === 'オフ');
  assert.equal(JSON.parse(readFileSync(join(dataDir, 'desktop.json'), 'utf8')).value.appFill, false, 'saved to desktop.json');
  await fill.locator('button', { hasText: 'オン' }).click();
  await page.waitForFunction(() => document.querySelector('#hostPage .chips [aria-checked="true"]')?.textContent === 'オン');
  assert.equal(JSON.parse(readFileSync(join(dataDir, 'desktop.json'), 'utf8')).value.appFill, true);
  // Arrow keys switch On/Off; Alt+Left on a toggle only goes back and changes nothing.
  const desktopJson = () => JSON.parse(readFileSync(join(dataDir, 'desktop.json'), 'utf8')).value;
  const lockRow = page.locator('#hostPage .chips').nth(1);
  await lockRow.locator('[aria-checked="true"]').focus();
  await page.keyboard.press('ArrowRight');
  await page.waitForFunction(() => document.querySelectorAll('#hostPage .chips')[1].querySelector('[aria-checked="true"]')?.textContent === 'オフ');
  assert.equal(desktopJson().lockOnSessionLock, false, 'ArrowRight saved Off');
  await page.keyboard.press('ArrowLeft');
  await page.waitForFunction(() => document.querySelectorAll('#hostPage .chips')[1].querySelector('[aria-checked="true"]')?.textContent === 'オン');
  assert.equal(desktopJson().lockOnSessionLock, true, 'ArrowLeft saved On');
  const before = JSON.stringify(desktopJson());
  await page.keyboard.press('Alt+ArrowLeft');
  await page.waitForSelector('#setMain:not([hidden])', { state: 'attached' });
  await sleep(500);
  assert.equal(JSON.stringify(desktopJson()), before, 'Alt+Left did not change a setting');
  assert.equal(await page.evaluate(() => document.activeElement?.id), 'hostOpen', 'back returns to the row');
  await row.click();
  await page.waitForSelector('#hostPage .set-group', { timeout: 15000 });
  await page.click('#setBack');
  await page.waitForSelector('#setMain:not([hidden])', { state: 'attached' });
  assert.equal(await page.evaluate(() => document.activeElement?.id), 'hostOpen', 'the back button returns to the row');
  await page.keyboard.press('Escape');
  await page.waitForSelector('#setSheet:not(.open)', { state: 'attached' });
});

test('no CSP violations, console errors, exceptions or IPC fallbacks', () => {
  assert.deepEqual(problems, []);
});

// Last: replaces the running app with a fresh one on an empty data folder.
test('first run: start from an Akari backup through the setup screen', async () => {
  assert.equal((await send({ type: 'vault/unlock', masterPassword: MASTER })).ok, true);
  const { json } = (await send({ type: 'vault/export' })).data;
  const backupFile = join(work, 'akari-backup.json');
  writeFileSync(backupFile, json);
  await closeGracefully();

  seedSettings(restoreDir);
  await launch(restoreDir);
  await page.waitForSelector('#gate.on[data-mode="setup"]', { timeout: 30000 });
  const entry = page.locator('#gate button:has-text("Akari のバックアップから始める")');
  assert.equal(await entry.count(), 1, 'the setup screen offers the backup (platform layer U1)');
  await entry.click();
  await page.waitForURL(/\/desktop\/views\/restore\.html$/, { timeout: 15000 });
  await page.waitForSelector('#restoreGo:not([disabled])', { timeout: 15000 });

  // The file slot is Akari's own .drop part: a prompt first, then the file's name.
  assert.equal(await page.textContent('#fileName'), 'ファイルを選ぶ…');
  const slot = await page.evaluate(() => {
    const drop = document.getElementById('fileDrop');
    const input = document.getElementById('restoreFile');
    return { hasFile: drop.classList.contains('has-file'), opacity: getComputedStyle(input).opacity, icon: !!drop.querySelector('.drop-ico svg') };
  });
  assert.deepEqual(slot, { hasFile: false, opacity: '0', icon: true }, 'the native file button is not shown');
  await page.setInputFiles('#restoreFile', backupFile);
  assert.equal(await page.textContent('#fileName'), basename(backupFile), 'the slot shows the chosen file');
  assert.equal(await page.evaluate(() => document.getElementById('fileDrop').classList.contains('has-file')), true);
  await page.fill('#restorePw', 'wrong password');
  await page.press('#restorePw', 'Enter');
  await page.waitForSelector('#restoreStatus.err', { timeout: 30000 });
  assert.ok(!existsSync(join(restoreDir, 'vault.json')), 'nothing written with a wrong password');

  await page.fill('#restorePw', MASTER);
  // Count the migrate_adopt IPC requests (Tauri's invoke cannot be wrapped:
  // it is defined read-only). Exactly 1 also proves the listener sees them.
  let migrateCalls = 0;
  const onRequest = (req) => { if (/^https:\/\/ipc\.localhost\/migrate_adopt\b/.test(req.url())) migrateCalls++; };
  page.on('request', onRequest);
  // Three submits in the same task: only the first may start a migration.
  // The page clears the password field when it starts, so it is filled again
  // before each extra submit: only the "already running" guard can stop them.
  await page.evaluate((pw) => {
    const form = document.getElementById('restoreForm');
    const field = document.getElementById('restorePw');
    form.requestSubmit();
    field.value = pw;
    form.requestSubmit();
    field.value = pw;
    form.dispatchEvent(new Event('submit', { cancelable: true }));
    field.value = '';
  }, MASTER);
  await page.waitForURL(/\/src\/popup\/popup\.html$/, { timeout: 30000 });
  page.off('request', onRequest);
  assert.equal(migrateCalls, 1, 'migrate_adopt ran exactly once');
  await page.waitForSelector('#app[data-phase="main"] .row', { timeout: 30000 });
  assert.match(await page.locator('.row').first().textContent(), /Kept/);
  const vault = JSON.parse(readFileSync(join(restoreDir, 'vault.json'), 'utf8'));
  assert.equal(vault.rev, 1, 'the record was written once, unchanged');
  assert.deepEqual(vault.value, JSON.parse(json).vault);

  // With a vault, the restore page sends the user straight back without a history entry.
  const length = await page.evaluate(() => history.length);
  const toRestore = page.waitForURL(/\/desktop\/views\/restore\.html$/, { timeout: 15000 });
  await page.evaluate(() => location.assign('/desktop/views/restore.html'));
  await toRestore;
  await page.waitForURL(/\/src\/popup\/popup\.html$/, { timeout: 15000 });
  await page.waitForSelector('#app[data-phase="main"]', { timeout: 30000 });
  assert.equal(await page.evaluate(() => history.length), length + 1, 'only the visit itself; replace() added nothing');
  assert.deepEqual(problems, [], 'no CSP violations, console errors or exceptions on the restore page either');
});
