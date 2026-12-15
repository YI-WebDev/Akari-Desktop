// End-to-end test of the resident (tray) behaviour of the real app (Windows only).
//
// What is checked here (docs/ARCHITECTURE.md §8, §9):
//   - closing the window hides it, the app keeps running, "Open" brings it back, "Quit" ends it
//   - locked and hidden => the main window and every WebView2 process of the app are gone
//   - a lock that the page does not confirm is finished by Rust, and the window is replaced
//   - auto-lock "never": a lock by hand removes keep.bin, and the next window shows the lock screen
//   - a sharing violation keeps the saved key revoked across restart until Rust retries
//   - `--minimized` starts with no window and no WebView2 process
//   - Windows lock / sleep (made-up messages to the app's own hidden window) lock at once
//   - start at sign-in writes and removes the Run value (in a test key, never the real one)
//   - the context menu keeps only the edit items; a start that fails says why
//
// Like webview2.test.mjs this runs quietly by default: the window is off-screen
// and never focused. The tray menu itself is not clicked; its three actions are
// sent through the debug-only hook (see harness.mjs).

import { test, before, after } from 'node:test';
import assert from 'node:assert/strict';
import { execFileSync, spawn } from 'node:child_process';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import {
  VISIBLE, appEnv, appWindow, build, cdpAnswers, connectCDP, exe, findPage, killTree, readRegistryValue, removeTestRunKey,
  seedSettings, sleep, systemEvent, testRunKey, trayHook, until, waitForExit, webviewChildren,
} from './harness.mjs';

const PORT = 9800 + Math.floor(Math.random() * 150);
const MASTER = 'phase four e2e master password';
const REAL_RUN_KEY = 'Software\\Microsoft\\Windows\\CurrentVersion\\Run';

const work = mkdtempSync(join(tmpdir(), 'akari-e2e-resident-'));
const dataDir = join(work, 'data');
const userData = join(work, 'webview');
const runId = `e2e-${process.pid}`;
const runKey = testRunKey(runId);
const env = appEnv({ port: PORT, userData, dataDir, runKey });
const realRunValueBefore = readRegistryValue(REAL_RUN_KEY, 'Akari');

let app = null;
/** Every app process started here, so none is left behind when a test fails. */
const started = [];
let browser = null;
let page = null;
let stderr = '';
const problems = [];
/** Seconds it took the WebView2 processes to go after a window was destroyed. */
const teardownSeconds = [];
/** What the context menu held: over a field, over a selection. */
const menus = [];
/** Seconds from asking for "Quit" (a second process starts and hands over) to the app's exit. */
const quitSeconds = [];
let peekSeconds = null;
let peekVisibility = null;

const send = (msg) => page.evaluate((m) => chrome.runtime.sendMessage(m), msg);
const invoke = (cmd, args) => page.evaluate(([c, a]) => window.__TAURI_INTERNALS__.invoke(c, a), [cmd, args]);
const windowState = () => appWindow(app.pid, 'state');
const children = () => webviewChildren(app.pid);

function start(args = [], extraEnv = {}) {
  // A test that failed may have left its app running; a new one would only hand over to it.
  killTree(app);
  stderr = '';
  app = spawn(exe, args, { env: { ...env, ...extraEnv }, stdio: ['ignore', 'ignore', 'pipe'] });
  started.push(app);
  app.stderr.setEncoding('utf8');
  app.stderr.on('data', (chunk) => { stderr += chunk; });
}

/** Connects to the page of the window that exists now. */
async function attach(pathPart = '/src/popup/popup.html') {
  await detach();
  browser = await connectCDP(PORT);
  page = await findPage(browser, pathPart);
  assert.ok(page, `the page ${pathPart} is open in the main window`);
  const cdp = await page.context().newCDPSession(page);
  const note = (where, level, text, url = '') => {
    if (/\/favicon\.ico$/.test(url)) return;
    if (level === 'error' || /IPC custom protocol failed|Content Security Policy|Refused to/i.test(text)) problems.push(`${where} ${level}: ${text} ${url}`.trim());
  };
  cdp.on('Log.entryAdded', ({ entry }) => note('log', entry.level, entry.text, entry.url));
  cdp.on('Runtime.consoleAPICalled', (e) => note('console', e.type, e.args.map((a) => a.value ?? a.description ?? '').join(' ')));
  await cdp.send('Log.enable');
  await cdp.send('Runtime.enable');
}

async function detach() {
  const old = browser;
  browser = null;
  page = null;
  // The browser may already be gone with its window; never wait long for it.
  if (old) await Promise.race([old.close().catch(() => {}), sleep(3000)]);
}

/** The tray's "Quit": the app ends by itself, with exit code 0, in about three seconds at most. */
async function quit() {
  await detach();
  const started = Date.now();
  assert.equal(await trayHook(env, 'quit'), 0, 'the request was handed to the running app');
  assert.equal(await waitForExit(app, 15000), 0, 'the app ended after "Quit"');
  return (Date.now() - started) / 1000;
}

/** Waits until the main window is destroyed and no WebView2 process of the app is left. */
async function assertNoWebView(what) {
  const started = Date.now();
  assert.equal(await until(windowState, 'no-window'), 'no-window', `${what}: the main window is destroyed`);
  assert.equal(await until(children, 0, 20000), 0, `${what}: no msedgewebview2.exe is left under the app`);
  teardownSeconds.push(Math.round((Date.now() - started) / 100) / 10);
  assert.equal(await cdpAnswers(PORT), false, `${what}: nothing answers on the debugging port`);
  assert.equal(app.exitCode, null, `${what}: the app itself keeps running`);
}

const status = async () => (await send({ type: 'vault/status' }))?.data;

/** Unlocks through the lock screen, like a user. Does nothing if the vault is unlocked already. */
async function unlockThroughTheLockScreen() {
  if ((await status())?.locked === false) return;
  await page.waitForSelector('#gate.on[data-mode="lock"]', { timeout: 30000 });
  await page.fill('#lockInput', MASTER);
  await page.press('#lockInput', 'Enter');
  await page.waitForSelector('#app[data-phase="main"] .row', { timeout: 30000 });
}

before(() => {
  build();
  seedSettings(dataDir);
});

after(async () => {
  await detach();
  for (const child of started) killTree(child);
  removeTestRunKey(runId);
  rmSync(work, { recursive: true, force: true, maxRetries: 10, retryDelay: 300 });
});

test('close hides the window, the app keeps running, Open shows it again, Quit ends it', async () => {
  start();
  await attach();
  await page.waitForSelector('#gate.on[data-mode="setup"]', { timeout: 30000 });
  await page.fill('#setupPw', MASTER);
  await page.fill('#setupPw2', MASTER);
  await page.click('#setupSubmit');
  await page.waitForSelector('#app[data-phase="main"]', { timeout: 30000 });
  const kept = await send({ type: 'vault/saveItem', item: { type: 'login', title: 'Kept', username: 'bob', password: 'kept-password-1', url: 'https://kept.example', vault: 'personal' } });
  assert.equal(kept.ok, true, JSON.stringify(kept));
  assert.equal(windowState(), 'visible');

  // The close button.
  assert.equal(appWindow(app.pid, 'close'), 'ok');
  assert.equal(await until(windowState, 'hidden'), 'hidden', 'closing hides the window');
  assert.equal(app.exitCode, null, 'the app is still running');
  assert.ok(existsSync(join(dataDir, 'window-state.json')), 'the window state is saved when the window is hidden');
  // Unlocked and hidden: the WebView stays (U1) and the vault stays unlocked.
  assert.deepEqual(await status(), { initialized: true, locked: false, passwordless: false });
  assert.ok(children() > 0, 'the hidden WebView is kept while unlocked');

  // "Open" in the tray menu.
  assert.equal(await trayHook(env, 'open'), 0);
  assert.equal(await until(windowState, 'visible'), 'visible', 'Open shows the same window again');
  assert.deepEqual(await status(), { initialized: true, locked: false, passwordless: false }, 'still unlocked, same page');
  assert.equal((await send({ type: 'vault/getAll' })).data.items.length, 1);

  // A second launch (no arguments) does the same as Open.
  assert.equal(appWindow(app.pid, 'close'), 'ok');
  assert.equal(await until(windowState, 'hidden'), 'hidden');
  const second = spawn(exe, [], { env: { ...env, WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: '' }, stdio: 'ignore' });
  assert.equal(await waitForExit(second, 20000), 0, 'the second process ended by itself');
  assert.equal(await until(windowState, 'visible'), 'visible', 'a second launch shows the window');

  const seconds = await quit();
  quitSeconds.push(seconds);
  assert.ok(seconds < 6, `Quit took ${seconds} s`);
  assert.ok(!existsSync(join(dataDir, 'keep.bin')));
});

test('locked and hidden: the window and every WebView2 process of the app are gone; Open shows the lock screen', async () => {
  start();
  await attach();
  await unlockThroughTheLockScreen();

  // Lock in the page while it is on screen: the window stays and shows the lock screen.
  await page.click('#lockBtn');
  await page.waitForSelector('#gate.on[data-mode="lock"]');
  await sleep(500);
  assert.equal(windowState(), 'visible', 'a visible window is not destroyed by a lock');
  // Now hide it: locked and hidden.
  assert.equal(appWindow(app.pid, 'close'), 'ok');
  await detach();
  await assertNoWebView('lock, then hide');

  assert.equal(await trayHook(env, 'open'), 0);
  assert.equal(await until(windowState, 'visible'), 'visible', 'Open creates the window again');
  await attach();
  await unlockThroughTheLockScreen();

  // The other order: hide while unlocked, then "Lock" in the tray menu.
  assert.equal(appWindow(app.pid, 'close'), 'ok');
  assert.equal(await until(windowState, 'hidden'), 'hidden');
  await detach();
  assert.equal(await trayHook(env, 'lock'), 0);
  await assertNoWebView('hide, then tray Lock');

  // A second launch creates the window again; it shows the lock screen.
  const second = spawn(exe, [], { env: { ...env, WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: '' }, stdio: 'ignore' });
  assert.equal(await waitForExit(second, 20000), 0);
  assert.equal(await until(windowState, 'visible'), 'visible');
  await attach();
  await page.waitForSelector('#gate.on[data-mode="lock"]', { timeout: 30000 });
  assert.deepEqual(await status(), { initialized: true, locked: true, passwordless: false });
  assert.equal(await page.locator('.row').count(), 0);
});

test('tray Lock with the window on screen: the page locks and stays', async () => {
  await unlockThroughTheLockScreen();
  await page.evaluate(() => { window.__samePage = true; });
  assert.equal(await trayHook(env, 'lock'), 0);
  await page.waitForSelector('#gate.on[data-mode="lock"]', { timeout: 10000 });
  await sleep(500);
  assert.equal(windowState(), 'visible');
  assert.equal(await page.evaluate(() => window.__samePage === true), true, 'the page itself locked; it was not replaced');
  assert.deepEqual(await status(), { initialized: true, locked: true, passwordless: false });
});

test('the auto-lock alarm: the page locks; a hidden page is destroyed afterwards', async () => {
  // On screen: Rust's timer tells the page, the page locks and stays.
  await unlockThroughTheLockScreen();
  await page.evaluate(() => { window.__samePage = true; });
  await invoke('alarm_create', { name: 'akari-autolock', delayMs: 1500 });
  await page.waitForSelector('#gate.on[data-mode="lock"]', { timeout: 15000 });
  await sleep(2500);
  assert.equal(windowState(), 'visible');
  assert.equal(await page.evaluate(() => window.__samePage === true), true, 'not replaced: the page confirmed in time');

  // Hidden: the same, and then no WebView is left.
  await unlockThroughTheLockScreen();
  assert.equal(appWindow(app.pid, 'close'), 'ok');
  assert.equal(await until(windowState, 'hidden'), 'hidden');
  await invoke('alarm_create', { name: 'akari-autolock', delayMs: 1500 });
  await detach();
  await assertNoWebView('hidden, auto-lock alarm');
  assert.equal(await trayHook(env, 'open'), 0);
  assert.equal(await until(windowState, 'visible'), 'visible');
  await attach();
  await page.waitForSelector('#gate.on[data-mode="lock"]', { timeout: 30000 });
});

test('a page that does not confirm the lock is locked by Rust and replaced by a fresh lock screen', async () => {
  await unlockThroughTheLockScreen();
  await page.evaluate(() => { window.__oldPage = true; });
  // The page is stuck for longer than Rust waits (2 s).
  page.evaluate(() => { const end = Date.now() + 8000; while (Date.now() < end) { /* busy */ } }).catch(() => {});
  await sleep(300);
  const asked = Date.now();
  assert.equal(await trayHook(env, 'lock'), 0);
  // The old window goes and a new one comes: wait for a page that is not the old one.
  let fresh = false;
  const deadline = Date.now() + 30000;
  while (!fresh && Date.now() < deadline) {
    await sleep(500);
    try {
      await attach();
      fresh = await Promise.race([page.evaluate(() => window.__oldPage !== true), sleep(1500).then(() => false)]);
    } catch { /* the old browser is going away */ }
  }
  assert.ok(fresh, 'a new page replaced the stuck one');
  assert.ok(Date.now() - asked < 20000);
  assert.equal(windowState(), 'visible', 'it was on screen, so the lock screen is shown again');
  await page.waitForSelector('#gate.on[data-mode="lock"]', { timeout: 30000 });
  assert.deepEqual(await status(), { initialized: true, locked: true, passwordless: false }, 'Rust removed the session key');
});

test('Windows lock and sleep lock at once, per their switches; "never" switches both off', async () => {
  const lockedByEvent = async (event, what, { unlockFirst = true } = {}) => {
    if (unlockFirst) await unlockThroughTheLockScreen();
    await page.evaluate(() => { window.__oldPage = true; });
    assert.equal(systemEvent(app.pid, event), 'ok');
    // Rust locks first and replaces the window; the new page shows the lock screen.
    let fresh = false;
    const deadline = Date.now() + 30000;
    while (!fresh && Date.now() < deadline) {
      await sleep(500);
      try {
        await attach();
        fresh = await Promise.race([page.evaluate(() => window.__oldPage !== true), sleep(1500).then(() => false)]);
      } catch { /* the old browser is going away */ }
    }
    assert.ok(fresh, `${what}: the window was replaced`);
    await page.waitForSelector('#gate.on[data-mode="lock"]', { timeout: 30000 });
    assert.deepEqual(await status(), { initialized: true, locked: true, passwordless: false }, what);
    assert.equal(windowState(), 'visible', `${what}: the lock screen is on screen`);
  };
  await lockedByEvent('lock', 'Windows lock (WTS_SESSION_LOCK)');
  await lockedByEvent('disconnect', 'remote disconnect');
  await lockedByEvent('suspend', 'sleep (PBT_APMSUSPEND)');
  // Already locked: the page is replaced all the same. An unlock that was under way on it
  // (key derivation, the wait after wrong passwords) must not land after Windows was locked.
  await lockedByEvent('lock', 'Windows lock on a lock screen', { unlockFirst: false });

  // Switched off in desktop.json: nothing happens.
  await unlockThroughTheLockScreen();
  await invoke('desktop_settings_set', { patch: { lockOnSessionLock: false, lockOnSuspend: false } });
  for (const event of ['lock', 'disconnect', 'suspend']) assert.equal(systemEvent(app.pid, event), 'ok');
  await sleep(1500);
  assert.deepEqual(await status(), { initialized: true, locked: false, passwordless: false }, 'both switches off: still unlocked');
  await invoke('desktop_settings_set', { patch: { lockOnSessionLock: true, lockOnSuspend: true } });

  // Auto-lock "never": the switches do not apply.
  const res = await send({ type: 'settings/set', patch: { autoLockMinutes: -1 }, masterPassword: MASTER });
  assert.equal(res.ok, true, JSON.stringify(res));
  assert.ok(existsSync(join(dataDir, 'keep.bin')), 'keep.bin written');
  for (const event of ['lock', 'suspend']) assert.equal(systemEvent(app.pid, event), 'ok');
  await sleep(1500);
  assert.deepEqual(await status(), { initialized: true, locked: false, passwordless: false }, '"never": Windows lock and sleep do not lock');
  assert.ok(existsSync(join(dataDir, 'keep.bin')));

  // Resume and a sign-out message do not break anything (sign-out wipes the key in memory).
  assert.equal(systemEvent(app.pid, 'resume'), 'ok');
  await sleep(300);
  assert.equal(app.exitCode, null);
});

test('auto-lock "never": a lock by hand removes keep.bin, and the next window shows the lock screen', async () => {
  // Hidden and unlocked ("never" is on from the test before), then "Lock" in the tray.
  assert.deepEqual(await status(), { initialized: true, locked: false, passwordless: false });
  assert.equal(appWindow(app.pid, 'close'), 'ok');
  assert.equal(await until(windowState, 'hidden'), 'hidden');
  await detach();
  assert.equal(await trayHook(env, 'lock'), 0);
  await assertNoWebView('"never", hide, tray Lock');
  assert.ok(!existsSync(join(dataDir, 'keep.bin')), 'keep.bin is gone although the page was destroyed (finding A-2)');

  assert.equal(await trayHook(env, 'open'), 0);
  assert.equal(await until(windowState, 'visible'), 'visible');
  await attach();
  await page.waitForSelector('#gate.on[data-mode="lock"]', { timeout: 30000 });
  assert.deepEqual(await status(), { initialized: true, locked: true, passwordless: false }, 'the lock by hand held');

  // The lock button in the page, then hide: same result.
  await unlockThroughTheLockScreen();
  assert.ok(existsSync(join(dataDir, 'keep.bin')), 'unlocking with "never" writes keep.bin again');
  await page.click('#lockBtn');
  await page.waitForSelector('#gate.on[data-mode="lock"]');
  assert.equal(appWindow(app.pid, 'close'), 'ok');
  await detach();
  await assertNoWebView('"never", lock button, hide');
  assert.ok(!existsSync(join(dataDir, 'keep.bin')));
  assert.equal(await trayHook(env, 'open'), 0);
  await until(windowState, 'visible');
  await attach();
  await page.waitForSelector('#gate.on[data-mode="lock"]', { timeout: 30000 });

  // "Quit" with "never": the key leaves memory, keep.bin stays for the next start.
  await unlockThroughTheLockScreen();
  assert.ok(existsSync(join(dataDir, 'keep.bin')));
  await quit();
  assert.ok(existsSync(join(dataDir, 'keep.bin')), 'Quit keeps keep.bin when auto-lock is "never"');
});

test('--minimized: no window and no WebView2 process; a never-shown window still runs the vault service', async () => {
  // Without the flags that keep an off-screen page awake: WebView2 as it is for a user.
  start(['--minimized'], { WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: `--remote-debugging-port=${PORT}` });
  await sleep(4000);
  assert.equal(app.exitCode, null, 'running in the tray');
  assert.equal(windowState(), 'no-window', 'no window was created');
  assert.equal(children(), 0, 'no WebView2 process');
  assert.equal(await cdpAnswers(PORT), false);

  // Another start at sign-in changes nothing.
  const again = spawn(exe, ['--minimized'], { env: { ...env, WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: '' }, stdio: 'ignore' });
  assert.equal(await waitForExit(again, 20000), 0);
  await sleep(1000);
  assert.equal(windowState(), 'no-window');

  // Measurement (finding T-7): a window that is created hidden and never shown.
  // "never" + keep.bin: the page resumes without a password, so its service must be running.
  const peeked = Date.now();
  assert.equal(await trayHook(env, 'peek'), 0);
  assert.equal(await until(windowState, 'hidden'), 'hidden', 'created, not shown');
  await attach();
  assert.deepEqual(await status(), { initialized: true, locked: false, passwordless: false }, 'the vault service answers in a never-shown WebView');
  peekSeconds = Math.round((Date.now() - peeked) / 100) / 10;
  // Recorded, not required: what the page itself believes about a window that was never shown.
  peekVisibility = await page.evaluate(() => document.visibilityState);
  assert.equal((await send({ type: 'vault/getAll' })).data.items.length, 1);

  // Tray "Lock" with only keep.bin and no session would be the G-1 case; here the
  // hidden page holds the key, locks, and is destroyed.
  await detach();
  assert.equal(await trayHook(env, 'lock'), 0);
  await assertNoWebView('--minimized, peek, tray Lock');
  assert.ok(!existsSync(join(dataDir, 'keep.bin')));
  await quit();
});

test('--minimized with keep.bin and no page: tray Lock locks in Rust (finding G-1)', async () => {
  // Put keep.bin back: open, unlock with "never" still set, quit.
  start();
  await attach();
  await unlockThroughTheLockScreen();
  assert.ok(existsSync(join(dataDir, 'keep.bin')));
  await quit();

  start(['--minimized']);
  await sleep(3000);
  assert.equal(windowState(), 'no-window');
  assert.equal(await trayHook(env, 'lock'), 0);
  assert.equal(await until(() => existsSync(join(dataDir, 'keep.bin')), false, 5000), false, 'Rust removed keep.bin without any page');
  assert.equal(windowState(), 'no-window', 'locking did not create a window');
  assert.equal(children(), 0);

  assert.equal(await trayHook(env, 'open'), 0);
  assert.equal(await until(windowState, 'visible'), 'visible');
  await attach();
  await page.waitForSelector('#gate.on[data-mode="lock"]', { timeout: 30000 });
  assert.deepEqual(await status(), { initialized: true, locked: true, passwordless: false });
});

test('a failed tray lock cleanup survives a restart and finishes without another unlock', async () => {
  const key = join(dataDir, 'keep.bin');
  const marker = join(dataDir, 'keep.revoked');
  await unlockThroughTheLockScreen();
  await quit();
  assert.ok(existsSync(key), 'never-lock kept the test key');

  // Deny deletion while allowing reads. No key bytes are read by the helper.
  const holder = spawn('powershell.exe', ['-NoProfile', '-NonInteractive', '-Command', `
    $ErrorActionPreference = 'Stop'
    $file = [IO.File]::Open($env:AKARI_E2E_KEEP, 'Open', 'Read', 'Read')
    try { [Console]::WriteLine('held'); [Console]::Out.Flush(); [void][Console]::ReadLine() }
    finally { $file.Dispose() }
  `], { windowsHide: true, env: { ...process.env, AKARI_E2E_KEEP: key }, stdio: ['pipe', 'pipe', 'ignore'] });
  started.push(holder);
  let output = '';
  holder.stdout.on('data', (chunk) => { output += chunk; });
  try {
    assert.equal(await until(() => output.trim(), 'held'), 'held');
    start(['--minimized']);
    await sleep(3000);
    assert.equal(windowState(), 'no-window');
    assert.equal(await trayHook(env, 'lock'), 0);
    assert.equal(await until(() => existsSync(marker), true), true);
    await quit();
    assert.ok(existsSync(key) && existsSync(marker), 'both files survived the exit');

    start();
    await attach();
    await page.waitForSelector('#gate.on[data-mode="lock"]', { timeout: 30000 });
    assert.equal((await status()).locked, true);
    assert.equal((await send({ type: 'vault/getAll' })).error?.code, 'LOCKED');
    assert.match(await page.textContent('#lockStatus'), /keep\.bin/);
  } finally {
    holder.stdin.end();
    if (await waitForExit(holder, 5000) === null) killTree(holder);
  }
  // No status/read request here: it would itself retry and mask a missing timer.
  assert.equal(await until(() => existsSync(key) || existsSync(marker), false, 80000), false);
  await page.waitForFunction(() => !document.getElementById('lockStatus').textContent.includes('keep.bin'));
  assert.equal((await status()).locked, true);
});

test('the context menu: edit items over a field and a selection, none elsewhere', async () => {
  if (VISIBLE) return; // The quiet mode reports the menu instead of popping it up.
  const menuAfter = async (act) => {
    const from = stderr.length;
    await act();
    let line = null;
    for (let i = 0; i < 40 && !line; i++) {
      await sleep(100);
      line = /\[akari\] context menu: (.*)/.exec(stderr.slice(from))?.[1]?.trim() ?? null;
    }
    return line;
  };
  // An input.
  const field = await menuAfter(() => page.click('#lockInput', { button: 'right' }));
  assert.ok(field, 'WebView2 reported the context menu request to Rust');
  const items = field.split(',');
  assert.ok(items.includes('paste'), `paste is offered in a field: ${field}`);
  for (const item of items) assert.ok(['cut', 'copy', 'paste', 'selectAll'].includes(item), `only edit items: ${field}`);
  menus.push(`field: ${field}`);
  // Plain page background, nothing selected.
  await page.evaluate(() => getSelection().removeAllRanges());
  assert.equal(await menuAfter(() => page.mouse.click(5, 5, { button: 'right' })), 'none');
  // Selected text outside a field (a value in the detail pane can be selected).
  await unlockThroughTheLockScreen();
  await page.locator('.row').first().click();
  await page.waitForSelector('.f-value', { timeout: 15000 });
  const box = await page.evaluate(() => {
    const el = document.querySelector('.f-value');
    const range = document.createRange();
    range.selectNodeContents(el);
    const sel = getSelection();
    sel.removeAllRanges();
    sel.addRange(range);
    const r = el.getBoundingClientRect();
    return { x: r.x + r.width / 2, y: r.y + r.height / 2, text: String(sel) };
  });
  assert.ok(box.text, 'some text is selected');
  const selection = await menuAfter(() => page.mouse.click(box.x, box.y, { button: 'right' }));
  assert.ok(selection && selection !== 'none', `a selection gets a menu: ${selection}`);
  for (const item of selection.split(',')) assert.ok(['cut', 'copy', 'paste', 'selectAll'].includes(item), `only edit items: ${selection}`);
  assert.ok(selection.split(',').includes('copy'), `copy is offered for a selection: ${selection}`);
  menus.push(`selection: ${selection}`);
  await page.evaluate(() => getSelection().removeAllRanges());
});

test('start at sign-in: the switch writes and removes the Run value (in the test key)', async () => {
  await unlockThroughTheLockScreen();
  assert.equal((await send({ type: 'settings/set', patch: { autoLockMinutes: 15 } })).ok, true);
  assert.deepEqual(await invoke('autostart_get'), { enabled: false, disabledByWindows: false }, 'off by default');
  assert.equal(readRegistryValue(runKey, 'Akari'), null);

  await page.click('#menuBtn');
  await page.click('#openSettings');
  await page.waitForSelector('#setSheet.open');
  await page.locator('#hostOpen').click();
  await page.waitForSelector('#hostPage .set-group', { timeout: 15000 });
  assert.equal(await page.locator('#hostPage .set-group').count(), 5, 'fill, quick search, lock, start, shortcuts');
  const row = page.locator('#hostPage .set-row', { hasText: 'サインイン時に起動' });
  assert.equal(await row.count(), 1);
  const chips = row.locator('.chips');
  assert.equal(await chips.locator('[aria-checked="true"]').textContent(), 'オフ');
  assert.equal(await row.locator('.set-warn').isHidden(), true);

  await chips.locator('button', { hasText: 'オン' }).click();
  await page.waitForFunction(() => [...document.querySelectorAll('#hostPage .set-row')].find((r) => r.textContent.includes('サインイン時に起動'))?.querySelector('[aria-checked="true"]')?.textContent === 'オン');
  assert.equal(readRegistryValue(runKey, 'Akari'), `"${exe}" --minimized`, 'the quoted exe path and --minimized');
  assert.deepEqual(await invoke('autostart_get'), { enabled: true, disabledByWindows: false });
  assert.ok(!existsSync(join(dataDir, 'desktop.json')) || !('autostart' in JSON.parse(readFileSync(join(dataDir, 'desktop.json'), 'utf8')).value), 'nothing about it in desktop.json');

  // Windows' own switch (Settings > Apps > Startup) says off: reported, not overridden.
  execFileSync('reg', ['add', `HKCU\\${runKey}-Approved`, '/v', 'Akari', '/t', 'REG_BINARY', '/d', '030000000000000000000000', '/f'], { stdio: 'ignore' });
  assert.deepEqual(await invoke('autostart_get'), { enabled: true, disabledByWindows: true });
  await page.click('#setBack');
  await page.waitForSelector('#setMain:not([hidden])', { state: 'attached' });
  await page.locator('#hostOpen').click();
  await page.waitForSelector('#hostPage .set-group', { timeout: 15000 });
  const warn = page.locator('#hostPage .set-row', { hasText: 'サインイン時に起動' }).locator('.set-warn');
  assert.match(await warn.textContent(), /Windows の設定で無効になっています/);
  assert.equal(await warn.isVisible(), true);

  await page.locator('#hostPage .set-row', { hasText: 'サインイン時に起動' }).locator('.chips button', { hasText: 'オフ' }).click();
  assert.equal(await until(() => readRegistryValue(runKey, 'Akari'), null, 5000), null, 'the value is removed');
  assert.deepEqual(await invoke('autostart_get'), { enabled: false, disabledByWindows: false });
  await page.keyboard.press('Escape');
  await page.keyboard.press('Escape');

  assert.equal(readRegistryValue(REAL_RUN_KEY, 'Akari'), realRunValueBefore, 'the real Run key was never touched');
});

test('no CSP violations, console errors or IPC fallbacks in any of the windows', async () => {
  assert.deepEqual(problems, []);
  await quit();
});

test('release-style start: without the WEBVIEW2_* variables no debugging port is opened', async () => {
  // AKARI_DESKTOP_STRIP_ENV=1 makes the debug build remove the variables like a release build does.
  start([], { AKARI_DESKTOP_STRIP_ENV: '1' });
  assert.equal(await until(windowState, 'visible', 30000), 'visible', 'the window opened');
  assert.ok(await until(async () => children() > 0, true, 20000), 'its WebView2 is running');
  await sleep(3000);
  assert.equal(await cdpAnswers(PORT), false, 'the debugging port asked for in WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS is not open');
  assert.ok(existsSync(join(dataDir, 'webview2')), 'WEBVIEW2_USER_DATA_FOLDER was ignored too: the profile is in the test data folder');
  await quit();
});

test('a start that fails says why and exits with an error code', async () => {
  // The data folder cannot be created: its parent is a file.
  const blocker = join(work, 'not-a-folder');
  writeFileSync(blocker, 'x');
  mkdirSync(join(work, 'other'), { recursive: true });
  const failing = spawn(exe, [], { env: { ...env, AKARI_DESKTOP_DATA_DIR: join(blocker, 'data'), AKARI_DESKTOP_E2E_QUIET: '1' }, stdio: ['ignore', 'ignore', 'pipe'] });
  let said = '';
  failing.stderr.setEncoding('utf8');
  failing.stderr.on('data', (c) => { said += c; });
  const code = await waitForExit(failing, 20000);
  if (code === null) killTree(failing);
  assert.equal(code, 1, 'exit code 1');
  // Shown as a message box; in the quiet mode it is written to stderr instead.
  assert.match(said, /\[akari-dialog\] データのフォルダーを用意できませんでした/);

  // The test hook is for a running app: with none, nothing is started.
  const orphan = spawn(exe, ['--akari-test=quit'], { env, stdio: 'ignore' });
  const orphanCode = await waitForExit(orphan, 20000);
  if (orphanCode === null) killTree(orphan);
  assert.equal(orphanCode, 1, 'a hook without a running app does not leave an app behind');
});

test('measurements', () => {
  console.log(`# Quit, from the request to the exit of the app: ${quitSeconds.join(', ')} s`);
  console.log(`# never-shown window: created, loaded and the vault resumed from keep.bin ${peekSeconds} s after the request (default WebView2 flags); document.visibilityState there: ${peekVisibility}`);
  console.log(`# context menu items left by the filter: ${menus.join(' | ')}`);
  console.log(`# WebView2 processes gone after the window was destroyed: ${teardownSeconds.join(', ')} s (window gone + process tree empty, polled)`);
});
