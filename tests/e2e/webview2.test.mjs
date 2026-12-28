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
// Closing the window only hides it (the app lives in the tray), so the app is
// ended with the tray's "Quit", sent through the debug-only hook (harness.mjs).
// The tray and the lifecycle of the window have their own file: resident.test.mjs.
//
// Quiet by default (run through scripts/e2e.mjs): the debug build reads
// AKARI_DESKTOP_E2E_QUIET and opens its window off-screen, unfocused and
// without a taskbar button; window actions never activate it. The F5 test
// (needs a real foreground window) and the save-dialog test (the modal dialog
// always takes the foreground) only run with AKARI_E2E_VISIBLE=1
// (`npm run e2e:visible`). The clipboard tests run separately in clipboard.test.mjs.

import { test, before, after } from 'node:test';
import assert from 'node:assert/strict';
import { execFile, spawn } from 'node:child_process';
import { promisify } from 'node:util';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { basename, join } from 'node:path';
import {
  VISIBLE, appEnv, appWindow as windowAction, build, connectCDP, exe, findPage, killTree, ps, removeTestRunKey, root, seedSettings,
  sleep, testRunKey, trayHook, waitForExit, watchPageErrors,
} from './harness.mjs';

const PORT = 9300 + Math.floor(Math.random() * 500);
const MASTER = 'phase one e2e master password';

const work = mkdtempSync(join(tmpdir(), 'akari-e2e-'));
const dataDir = join(work, 'data');
const restoreDir = join(work, 'data-restore');
const userData = join(work, 'webview');
// Start at sign-in is not used here, but nothing may ever reach the real Run key.
const runId = `e2e-main-${process.pid}`;

let app;
/** Every app process started here, so none is left behind when a test fails. */
const started = [];
let browser;
let page;
const problems = [];

/** Minimize, restore, resize or (visible mode) bring the app window forward. */
const appWindow = (action, ...args) => windowAction(app.pid, action, ...args);
const send = (msg) => page.evaluate((m) => chrome.runtime.sendMessage(m), msg);
/** The vault is still unlocked (an earlier step must not have locked it). */
async function assertUnlocked(where) {
  const st = await send({ type: 'vault/status' });
  assert.deepEqual(st?.data, { initialized: true, locked: false, passwordless: false }, `${where}: ${JSON.stringify(st)}`);
}
const invoke = (cmd, args) => page.evaluate(([c, a]) => window.__TAURI_INTERNALS__.invoke(c, a), [cmd, args]);

const env = (dir) => appEnv({ port: PORT, userData, dataDir: dir, runKey: testRunKey(runId) });

async function launch(dir, pathPart = '/src/popup/popup.html') {
  // A test that failed may have left its app running; a new one would only hand over to it.
  killTree(app);
  app = spawn(exe, [], { env: env(dir), stdio: 'ignore' });
  started.push(app);
  browser = await connectCDP(PORT);
  page = await findPage(browser, pathPart);
  assert.ok(page, `the page ${pathPart} is open in the main window`);

  await watchPageErrors(page, problems);
}

/** Ends the app like a user does: "Quit" in the tray menu. The app exits normally. */
async function quitGracefully(dir) {
  try { await browser?.close(); } catch { }
  assert.equal(await trayHook(env(dir), 'quit'), 0, 'the running app took the request');
  assert.equal(await waitForExit(app, 15000), 0, 'the app exited after "Quit"');
}

before(async () => {
  build();
  seedSettings(dataDir);
  await launch(dataDir);
});

after(async () => {
  try { await browser?.close(); } catch { }
  for (const child of started) killTree(child);
  removeTestRunKey(runId);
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

test('the desktop menu opens diagnostics through the dashboard and restores focus', async () => {
  await page.click('#menuBtn');
  await page.getByRole('menuitem', { name: /セキュリティダッシュボード/ }).click();
  await page.waitForSelector('#hsDashboard .sd-score');
  await page.click('#hsRefresh');
  await page.waitForSelector('#hsSub:has-text("ログイン 1 件")');
  await page.getByRole('button', { name: 'パスワード診断を開く' }).click();
  await page.waitForSelector('#hsList:focus');
  await page.keyboard.press('Escape');
  await page.waitForSelector('#hsDashboard button:focus');
  await page.keyboard.press('Escape');
  await page.waitForSelector('#menuBtn:focus');
});

test('holding Enter on Add 2FA in WebView2 never submits the newly opened editor', async () => {
  const revision = () => JSON.parse(readFileSync(join(dataDir, 'vault.json'), 'utf8')).rev;
  const before = revision();
  await page.click('#menuBtn');
  await page.click('#openDashboard');
  await page.click('#sd-no2fa');
  await page.focus('#hsPane .add-2fa');
  await page.keyboard.down('Enter');
  await page.waitForSelector('#edTitle:focus');
  await page.keyboard.down('Enter');
  await page.keyboard.up('Enter');
  assert.ok(await page.isVisible('#edTitle:focus'));
  await page.keyboard.press('Escape');
  await page.waitForSelector('#editor[hidden]', { state: 'attached' });
  assert.equal(revision(), before);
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

  await quitGracefully(dataDir);
  assert.ok(existsSync(join(dataDir, 'window-state.json')), 'window state saved on quit');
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
  assert.equal(await page.locator('#hostPage .set-group').count(), 5, 'fill, quick search, lock, start, shortcuts');
  assert.deepEqual(await page.locator('#hostPage .kbd').allTextContents(), ['Ctrl+Shift+F9', 'Ctrl+Shift+F8'], 'the default keys (fill, quick search); the test registers none (AKARI_DESKTOP_SHORTCUT=off)');
  assert.equal(await page.locator('#hostPage input.field').count(), 2, 'one field per key that takes a new key');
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
  // The switches in order: fill, quick search, Windows lock, sleep, start at sign-in.
  const lockRow = page.locator('#hostPage .chips').nth(2);
  await lockRow.locator('[aria-checked="true"]').focus();
  await page.keyboard.press('ArrowRight');
  await page.waitForFunction(() => document.querySelectorAll('#hostPage .chips')[2].querySelector('[aria-checked="true"]')?.textContent === 'オフ');
  assert.equal(desktopJson().lockOnSessionLock, false, 'ArrowRight saved Off');
  await page.keyboard.press('ArrowLeft');
  await page.waitForFunction(() => document.querySelectorAll('#hostPage .chips')[2].querySelector('[aria-checked="true"]')?.textContent === 'オン');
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

// The rest of the tests run on a fresh data folder.
test('first run: start from an Akari backup through the setup screen', async () => {
  assert.equal((await send({ type: 'vault/unlock', masterPassword: MASTER })).ok, true);
  const { json } = (await send({ type: 'vault/export' })).data;
  const backupFile = join(work, 'akari-backup.json');
  writeFileSync(backupFile, json);
  await quitGracefully(dataDir);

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

async function createZip(filename, ...entries) {
  const zip = join(work, filename);
  await promisify(execFile)(join(process.env.SystemRoot, 'System32', 'tar.exe'),
    ['--format=zip', '-cf', zip, '-C', work, ...entries], { windowsHide: true });
  return zip;
}

async function importSingleAttachment(source, filename, ...entries) {
  const zip = await createZip(filename, ...entries);
  await page.click('#menuBtn');
  await page.click('#openSettings');
  await page.click('#importOpen');
  await page.click(`.src[data-id="${source}"]`);
  await page.setInputFiles('#impFile', zip);
  await page.waitForSelector('#importPage .io-stats');
  assert.match(await page.textContent('#importPage .io-stats'), /添付ファイル1/);
  assert.doesNotMatch(await page.textContent('#importPage'), /添付ファイル .*件は読み込まれません/);
  await page.click('#importPage .io-foot .btn-primary');
  await page.waitForSelector('#importPage .io-result');
  const result = await page.textContent('#importPage .io-result');
  assert.match(result, /添付ファイル 1 件を追加/);
  assert.doesNotMatch(result, /読み込みませんでした|追加済み/);
  await page.click('#importPage .io-foot .btn-primary');
}

test('importing a Proton Pass ZIP in WebView2 stores the attachment in the restored vault', async () => {
  const folder = join(work, 'Proton Pass');
  const payload = Buffer.from([0, 127, 128, 255]);
  const note = { state: 1, files: ['demo.bin'], data: { type: 'note', metadata: { name: 'Sample note', note: 'Demo' } } };
  mkdirSync(join(folder, 'files'), { recursive: true });
  writeFileSync(join(folder, 'data.json'), JSON.stringify({ vaults: { example: { items: [note] } } }));
  writeFileSync(join(folder, 'files', 'demo.bin'), payload);
  await importSingleAttachment('protonpass', 'sample.zip', 'Proton Pass');
  await page.click('#list .row:has-text("Sample note")');
  assert.equal(await page.textContent('#detail .at-pk .pk-user'), 'demo.bin');
  const item = (await send({ type: 'vault/getAll' })).data.items.find((i) => i.title === 'Sample note');
  const [file] = item.attachments;
  const box = JSON.parse(readFileSync(join(restoreDir, 'att', file.id + '.json'), 'utf8')).value;
  assert.deepEqual(Object.keys(box).sort(), ['ct', 'iv', 'v']);
  const read = await send({ type: 'vault/getAttachment', itemId: item.id, attachmentId: file.id });
  assert.equal(read.data.data, payload.toString('base64'));
  assert.deepEqual(problems, []);
});

test('a 1PUX document also referenced by a field is stored once without an attachment warning', async () => {
  const file = { documentId: 'one', fileName: 'doc.bin', decryptedSize: 4 };
  const payload = Buffer.from([1, 127, 128, 255]);
  const details = { documentAttributes: file, sections: [{ fields: [{ value: { file } }] }] };
  const items = [{ categoryUuid: '006', overview: { title: 'Sample document' }, details }];
  mkdirSync(join(work, 'files'), { recursive: true });
  writeFileSync(join(work, 'export.data'), JSON.stringify({ accounts: [{ vaults: [{ items }] }] }));
  writeFileSync(join(work, 'files', 'one__doc.bin'), payload);
  await importSingleAttachment('1password', 'documents.1pux', 'export.data', 'files');
  const item = (await send({ type: 'vault/getAll' })).data.items.find((i) => i.title === 'Sample document');
  assert.equal(item.attachments.length, 1);
  const read = await send({ type: 'vault/getAttachment', itemId: item.id, attachmentId: item.attachments[0].id });
  assert.equal(read.data.data, payload.toString('base64'));
  assert.deepEqual(problems, []);
});

test('WebView2 can pick a ZIP directly and inspect excluded attachments without saving', async () => {
  const items = [{ files: ['missing.pdf'], data: { type: 'note', metadata: { name: 'Demo note', note: 'Dummy' } } }];
  writeFileSync(join(work, 'data.json'), JSON.stringify({ vaults: { example: { items } } }));
  const zip = await createZip('incomplete.zip', 'data.json');
  const before = (await send({ type: 'vault/getAll' })).data.items.length;
  await page.click('#menuBtn');
  await page.click('#openSettings');
  await page.click('#importOpen');
  await page.waitForSelector('#importPage .src');
  const choose = page.getByRole('button', { name: 'ZIPを選ぶ', exact: true });
  assert.equal(await choose.count(), 1);
  const [chooser] = await Promise.all([page.waitForEvent('filechooser'), choose.click()]);
  assert.equal(await chooser.element().getAttribute('accept'), '.zip');
  assert.equal(chooser.isMultiple(), false);
  await chooser.setFiles(zip);
  await page.waitForSelector('#importPage .io-stats');
  assert.match(await page.textContent('#importPage .io-warns'), /添付ファイル 1 件/);
  assert.doesNotMatch(await page.textContent('#importPage'), /missing\.pdf|元の ZIP/);
  await page.click('#importPage .io-skipped summary');
  await page.waitForSelector('#importPage .io-skipped li');
  assert.match(await page.textContent('#importPage .io-skipped'), /missing\.pdf.*Demo note.*見つかりません/);
  await page.click('#importPage .io-foot .btn-text');
  await page.waitForSelector('#impFile');
  assert.doesNotMatch(await page.textContent('#importPage'), /missing\.pdf/);
  await page.setInputFiles('#impFile', join(work, 'data.json'));
  await page.waitForSelector('#importPage .io-stats');
  assert.match(await page.textContent('#importPage .io-note'), /元の ZIP を展開せずに選んでください/);
  await page.click('#setSheet [data-close]');
  assert.equal((await send({ type: 'vault/getAll' })).data.items.length, before);
  assert.deepEqual(problems, []);
});
