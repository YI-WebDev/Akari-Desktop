// Shared pieces of the WebView2 E2E tests (Windows only): how the debug build
// is started, driven and stopped without touching the real data folder, the
// real `Run` key or the person at the PC.
//
// Since phase 4 the app lives in the tray: closing its window only hides it,
// and with the vault locked the hidden window (and every WebView2 process) is
// destroyed. So the tests
//   - end the app with the tray's "Quit", sent through the debug-only hook
//     (`akari-desktop.exe --akari-test=quit`, handled by the running app), and
//   - connect to the page again whenever the window was created anew.

import { execFileSync, spawn } from 'node:child_process';
import { mkdirSync, writeFileSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { chromium } from 'playwright';

export const root = resolve(dirname(fileURLToPath(import.meta.url)), '..', '..');
export const exe = join(root, 'target', 'debug', 'akari-desktop.exe');
export const VISIBLE = process.env.AKARI_E2E_VISIBLE === '1';

export const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
export const ps = (cmd) => execFileSync('powershell', ['-NoProfile', '-Command', cmd], { encoding: 'utf8' }).trim();
const script = (name, ...args) => execFileSync('powershell', ['-NoProfile', '-ExecutionPolicy', 'Bypass', '-File',
  join(root, 'tests', 'e2e', name), ...args.map(String)], { encoding: 'utf8' }).trim();

/**
 * Every Akari Desktop shares one single-instance lock (dev.akari.desktop), so a test's
 * launch would be handed to a copy that is already running: a release Akari would bring
 * its window to the front each time, and a debug one would obey the test hooks. Stop
 * before anything is started. Closing the window is not enough: use the tray's 「終了」.
 */
export function refuseIfAkariIsRunning() {
  const running = [];
  for (const image of ['akari-desktop.exe', 'Akari.exe']) {
    const out = execFileSync('tasklist', ['/FI', `IMAGENAME eq ${image}`, '/FO', 'CSV', '/NH'], { encoding: 'utf8' });
    if (out.toLowerCase().includes(`"${image.toLowerCase()}"`)) running.push(image);
  }
  if (running.length) {
    throw new Error(`Akari Desktop is running (${running.join(', ')}). End it from the tray (「終了」) before the E2E tests.`);
  }
}

/** Builds the frontend and the debug exe (both are quick when nothing changed). */
export function build() {
  if (process.platform !== 'win32') throw new Error('WebView2 E2E runs on Windows only');
  refuseIfAkariIsRunning();
  execFileSync(process.execPath, [join(root, 'scripts', 'build-frontend.mjs'), '--allow-dirty'], { stdio: 'inherit' });
  execFileSync('cargo', ['build', '-p', 'akari-desktop'], { cwd: root, stdio: 'inherit' });
}

/** settings.json in the store's envelope, so Akari starts in Japanese. */
export function seedSettings(dir, value = { language: 'ja' }) {
  mkdirSync(dir, { recursive: true });
  writeFileSync(join(dir, 'settings.json'), JSON.stringify({ rev: 1, value }));
}

/**
 * The registry key the app uses instead of the real `...\CurrentVersion\Run`
 * (debug builds only; the app accepts keys under Software\Akari-Desktop-Test\ only).
 */
export const testRunKey = (id) => `Software\\Akari-Desktop-Test\\${id}\\Run`;

/**
 * The environment of the app under test. Everything it writes goes to
 * temporary places: `dataDir` (vault, keep.bin, window state), `userData`
 * (the WebView2 profile) and `runKey` (start at sign-in).
 */
export function appEnv({ port, userData, dataDir, runKey, shortcut = 'off' }) {
  const e = {
    ...process.env,
    // Off-screen windows count as occluded; keep the page running as if visible.
    WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: `--remote-debugging-port=${port}`
      + (VISIBLE ? '' : ' --disable-features=CalculateNativeWinOcclusion --disable-backgrounding-occluded-windows --disable-renderer-backgrounding'),
    WEBVIEW2_USER_DATA_FOLDER: userData,
    AKARI_DESKTOP_DATA_DIR: dataDir,
    AKARI_DESKTOP_RUN_KEY: runKey,
    // Never the real Ctrl+Shift+F9 while somebody works at this PC: no global
    // shortcut at all, unless a test names a key nobody presses.
    AKARI_DESKTOP_SHORTCUT: shortcut,
  };
  // Not passed at all in visible mode (also drop ones inherited from the shell).
  delete e.AKARI_DESKTOP_E2E_QUIET;
  delete e.AKARI_DESKTOP_STRIP_ENV;
  if (!VISIBLE) e.AKARI_DESKTOP_E2E_QUIET = '1';
  return e;
}

/** Connects Playwright to the app's WebView2. Retries until `ms` have passed. */
export async function connectCDP(port, ms = 60000) {
  const deadline = Date.now() + ms;
  let last;
  while (Date.now() < deadline) {
    try {
      return await chromium.connectOverCDP(`http://127.0.0.1:${port}`);
    } catch (e) {
      last = e;
      await sleep(500);
    }
  }
  throw last;
}

/** True if something answers on the debugging port (a WebView2 is alive). */
export async function cdpAnswers(port) {
  try {
    const res = await fetch(`http://127.0.0.1:${port}/json/version`, { signal: AbortSignal.timeout(1500) });
    return res.ok;
  } catch {
    return false;
  }
}

/** The page whose URL contains `pathPart`, once it exists. */
export async function findPage(browser, pathPart = '/src/popup/popup.html', ms = 30000) {
  const deadline = Date.now() + ms;
  while (Date.now() < deadline) {
    const page = browser.contexts().flatMap((c) => c.pages()).find((p) => p.url().includes(pathPart));
    if (page) return page;
    await sleep(250);
  }
  return null;
}

export async function watchPageErrors(page, problems) {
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

export function waitForExit(child, ms) {
  return new Promise((resolveExit) => {
    if (child.exitCode !== null) return resolveExit(child.exitCode);
    const timer = setTimeout(() => resolveExit(null), ms);
    child.once('exit', (code) => { clearTimeout(timer); resolveExit(code); });
  });
}

/**
 * Acts on the app's main window without bringing it to the front
 * (app-window.ps1): minimize, restore, resize, close (= the close button),
 * state ('visible' | 'hidden'), or 'no-window' when there is none.
 */
export const appWindow = (pid, action, ...args) => script('app-window.ps1', '-ProcessId', pid, '-Action', action, ...args);

/** How many msedgewebview2.exe processes descend from the app's process. */
export const webviewChildren = (pid) => Number(script('webview-children.ps1', '-ProcessId', pid));

/**
 * Posts a made-up Windows message to the app's own hidden window
 * (system-event.ps1): 'lock' (Win+L), 'disconnect', 'suspend', 'resume' or
 * 'endsession'. Windows itself does nothing; the PC is not locked or suspended.
 */
export const systemEvent = (pid, event) => script('system-event.ps1', '-ProcessId', pid, '-Event', event);

/**
 * Posts WM_HOTKEY to the hidden window of the app's shortcut plugin
 * (hotkey-event.ps1), as Windows does when the registered key is pressed. No
 * key is pressed and nothing reaches any other app. `id` is the id the key was
 * registered with (the app writes it to stderr in quiet mode).
 */
export const hotkeyEvent = (pid, id, key) => script('hotkey-event.ps1', '-Action', 'post', '-ProcessId', pid, '-Id', id,
  '-Key', key.split('+').at(-1));

/** The script that holds Ctrl+Shift+Alt+F22 for `seconds`, as another app would. Resolves once it holds the key. */
export function holdHotkey(seconds) {
  const child = spawn('powershell', ['-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', join(root, 'tests', 'e2e', 'hotkey-event.ps1'),
    '-Action', 'hold', '-Seconds', String(seconds)], { stdio: ['ignore', 'pipe', 'ignore'] });
  return new Promise((resolveHeld) => {
    let out = '';
    child.stdout.setEncoding('utf8');
    child.stdout.on('data', (chunk) => {
      out += chunk;
      if (/held|failed/.test(out)) resolveHeld({ child, held: /held/.test(out) });
    });
    child.once('exit', () => resolveHeld({ child, held: /held/.test(out) }));
  });
}

/**
 * Starts the script that owns a window which does not respond (hung-window.ps1):
 * off screen, never activated. Resolves `{ child, hwnd }` once the window
 * exists. Windows counts it as not responding five seconds later.
 */
export function hungWindow(seconds) {
  const child = spawn('powershell', ['-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', join(root, 'tests', 'e2e', 'hung-window.ps1'),
    '-Action', 'hold', '-Seconds', String(seconds)], { stdio: ['ignore', 'pipe', 'ignore'] });
  return new Promise((resolveWindow) => {
    let out = '';
    child.stdout.setEncoding('utf8');
    child.stdout.on('data', (chunk) => {
      out += chunk;
      const hwnd = /^(\d+)\s*$/m.exec(out)?.[1];
      if (hwnd) resolveWindow({ child, hwnd });
    });
    child.once('exit', () => resolveWindow({ child, hwnd: null }));
  });
}

/** 'hung' if Windows counts the window as not responding right now, else 'responding'. */
export const windowIsHung = (hwnd) => script('hung-window.ps1', '-Action', 'check', '-Handle', hwnd);

/** Polls `read` until it returns `want` (compared with ===) or `ms` have passed. Returns the last value. */
export async function until(read, want, ms = 15000, every = 300) {
  const deadline = Date.now() + ms;
  let got = await read();
  while (got !== want && Date.now() < deadline) {
    await sleep(every);
    got = await read();
  }
  return got;
}

// A busy Windows executable can fail synchronously before spawn creates a process.
// Once a helper exists, never send its tray action a second time.
export async function startTrayHelper(start) {
  for (let attempt = 1; ; attempt++) {
    try {
      return start();
    } catch (error) {
      if (error.code !== 'EBUSY' || attempt >= 3) throw error;
      await sleep(100 * attempt);
    }
  }
}

/**
 * Does what the tray menu does, in the running app: a second launch with
 * `--akari-test=open|lock|quit|peek` hands the request over and exits
 * (debug builds only). Returns the second process's exit code.
 */
export async function trayHook(env, what, extraArgs = []) {
  const second = await startTrayHelper(() => spawn(exe, [`--akari-test=${what}`, ...extraArgs], {
    env: { ...env, WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: '' }, stdio: 'ignore',
  }));
  const code = await waitForExit(second, 20000);
  if (code === null) second.kill();
  return code;
}

/** Last resort: ends the app and its WebView2 processes. */
export function killTree(child) {
  if (child?.pid && child.exitCode === null) {
    try { execFileSync('taskkill', ['/PID', String(child.pid), '/T', '/F'], { stdio: 'ignore' }); } catch { }
  }
}

/** Removes a test's registry key (everything under Software\Akari-Desktop-Test\<id>). */
export function removeTestRunKey(id) {
  try { execFileSync('reg', ['delete', `HKCU\\Software\\Akari-Desktop-Test\\${id}`, '/f'], { stdio: 'ignore' }); } catch { }
  // The parent goes too once it is empty (reg delete without /f on a key with subkeys would ask; query first).
  try {
    const left = execFileSync('reg', ['query', 'HKCU\\Software\\Akari-Desktop-Test'], { encoding: 'utf8', stdio: ['ignore', 'pipe', 'ignore'] }).trim().split(/\r?\n/).filter((l) => l.trim());
    if (left.length <= 1) execFileSync('reg', ['delete', 'HKCU\\Software\\Akari-Desktop-Test', '/f'], { stdio: 'ignore' });
  } catch { }
}

/** Reads a string value under HKEY_CURRENT_USER, or null when it is not there. */
export function readRegistryValue(key, name) {
  try {
    const out = execFileSync('reg', ['query', `HKCU\\${key}`, '/v', name], { encoding: 'utf8', stdio: ['ignore', 'pipe', 'ignore'] });
    const line = out.split(/\r?\n/).find((l) => l.trim().startsWith(name));
    const m = line && /^\s*\S+\s+REG_\w+\s+(.*)$/.exec(line);
    return m ? m[1] : null;
  } catch {
    return null;
  }
}
