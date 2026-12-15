// End-to-end test of filling another app, as far as it can be checked without
// disturbing the person at the PC (Windows only).
//
// What is checked here (docs/APP-FILL.md §5.4, §9.7, §12):
//   - the global shortcut is registered through the plugin (a key no keyboard
//     has, never the real Ctrl+Shift+F9), and its handler runs on Tauri's main thread
//   - the shortcut creates the candidate window `picker`: no taskbar button,
//     never focused here, drawn with Akari's menu, clipped to the menu
//   - `picker` can call its own commands and nothing else; `main` cannot call
//     the picker's commands; neither can use the shortcut plugin from JS
//   - Rust asks the vault in `main` and gets the answer (the relay), also when
//     `main` has to be created first, hidden, and stays hidden
//   - a shortcut that another app holds is refused and not saved; switching
//     "fill other apps" off unregisters the key
//   - an app that does not respond (a test window that is never in front) gets
//     the copy hint with the list of logins, and Rust refuses to copy or fill
//     while the candidate window is not in front
//   - locked: the lock screen is shown with the note, unlocking brings the
//     candidates and puts main back where it was; closing main ends the wait
//
// What is NOT checked here, because it needs the candidate window to be the
// real foreground window (a choice only counts after it has been in front for
// half a second) and a real key press: choosing a row, the fill itself, a
// copy that goes through, and where the window appears. Those are the manual
// checks in TESTING.md. In quiet mode the shortcut's handler does not look
// at the foreground window: a press ends in the notice "no window", unless
// the test names its own window (which UI Automation is never asked about).

import { test, before, after } from 'node:test';
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { existsSync, mkdtempSync, readFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import {
  VISIBLE, appEnv, appWindow, build, connectCDP, exe, findPage, holdHotkey, hotkeyEvent, hungWindow, killTree, removeTestRunKey, seedSettings,
  sleep, testRunKey, trayHook, until, waitForExit, webviewChildren, windowIsHung,
} from './harness.mjs';

const PORT = 9960 + Math.floor(Math.random() * 30);
const MASTER = 'phase four appfill e2e password';
// Keys no keyboard has. The second is what the app is asked to change to; the third is held by "another app".
const TEST_KEY = 'Ctrl+Shift+Alt+F24';
const OTHER_KEY = 'Ctrl+Shift+Alt+F23';
const TAKEN_KEY = 'Ctrl+Shift+Alt+F22';
// The settings test releases F23 before the search test registers it. F21 may be held by Windows.
const SEARCH_KEY = OTHER_KEY;
const PICKER_PAGE = '/desktop/picker/picker.html';

const work = mkdtempSync(join(tmpdir(), 'akari-e2e-appfill-'));
const dataDir = join(work, 'data');
const runId = `e2e-appfill-${process.pid}`;
const env = appEnv({ port: PORT, userData: join(work, 'webview'), dataDir, runKey: testRunKey(runId), shortcut: TEST_KEY });

let app = null;
const started = [];
/** Helper scripts (a held key, a window that does not respond), so none is left behind. */
const helpers = [];
let browser = null;
let page = null;
let stderr = '';
const problems = [];
/** Milliseconds from the shortcut's handler to the candidate window being shown (off-screen, not activated). */
const shownAfterMs = [];
/** The same when no WebView2 process was running (the app sits in the tray, locked or not). */
let coldShownAfterMs = null;

const send = (msg) => page.evaluate((m) => chrome.runtime.sendMessage(m), msg);
/** Invokes a command from a page; resolves { ok, value } or { ok: false, code, message }. */
const invokeFrom = (target, cmd, args = {}) => target.evaluate(async ([c, a]) => {
  try {
    return { ok: true, value: await window.__TAURI_INTERNALS__.invoke(c, a) };
  } catch (e) {
    return { ok: false, code: e?.code ?? null, message: typeof e === 'string' ? e : String(e?.message ?? '') };
  }
}, [cmd, args]);
const windowState = (which = 'main') => appWindow(app.pid, 'state', '-Window', which);
/**
 * Esc / the close button of the candidate window. The window is destroyed by
 * the command, so its page may be gone before the answer arrives.
 */
async function cancelPicker(target, ticket = null) {
  try {
    return (await invokeFrom(target, 'appfill_cancel', { ticket })).ok;
  } catch (e) {
    return /closed/i.test(String(e?.message));
  }
}

function start(args = []) {
  killTree(app);
  stderr = '';
  app = spawn(exe, args, { env, stdio: ['ignore', 'ignore', 'pipe'] });
  started.push(app);
  app.stderr.setEncoding('utf8');
  app.stderr.on('data', (chunk) => { stderr += chunk; });
}

function watch(target, where) {
  target.on('console', (m) => {
    const text = m.text();
    // Tauri answers 500 for a file that does not exist; no page here has an icon.
    if (/favicon\.ico/.test(`${text} ${m.location()?.url ?? ''}`)) return;
    if (m.type() === 'error' || /IPC custom protocol failed|Content Security Policy|Refused to/i.test(text)) problems.push(`${where} ${m.type()}: ${text}`);
  });
  target.on('pageerror', (e) => problems.push(`${where} pageerror: ${e.message}`));
}

async function attach() {
  await detach();
  browser = await connectCDP(PORT);
  page = await findPage(browser);
  assert.ok(page, 'the main window page is open');
  watch(page, 'main');
}

async function detach() {
  const old = browser;
  browser = null;
  page = null;
  if (old) await Promise.race([old.close().catch(() => {}), sleep(3000)]);
}

/** Waits until stderr has a line matching `pattern` after position `from`; returns the match. */
async function line(pattern, from = 0, ms = 20000) {
  const deadline = Date.now() + ms;
  for (;;) {
    const m = pattern.exec(stderr.slice(from));
    if (m || Date.now() > deadline) return m;
    await sleep(100);
  }
}

async function quit() {
  await detach();
  assert.equal(await trayHook(env, 'quit'), 0);
  assert.equal(await waitForExit(app, 15000), 0, 'the app ended after "Quit"');
}

before(() => {
  build();
  seedSettings(dataDir);
});

after(async () => {
  await detach();
  for (const child of [...started, ...helpers]) killTree(child);
  removeTestRunKey(runId);
  rmSync(work, { recursive: true, force: true, maxRetries: 10, retryDelay: 300 });
});

const skipVisible = VISIBLE ? 'visible mode: the handler would look at the real foreground window; the manual checks cover that' : false;

test('the shortcut is registered through the plugin, with the test key, not Ctrl+Shift+F9', { skip: skipVisible }, async () => {
  start();
  await attach();
  await page.waitForSelector('#gate.on', { timeout: 60000 });
  assert.equal((await send({ type: 'vault/setup', masterPassword: MASTER })).ok, true);
  const saved = await send({ type: 'vault/saveItem', item: { type: 'login', title: 'E2E Login', username: 'e2e-user', password: 'e2e-secret-password', url: 'https://example.com', vault: 'personal' } });
  assert.equal(saved.ok, true, JSON.stringify(saved));

  const registered = await line(/\[akari\] appfill: shortcut registered=(\w+) id=(\d+) error=(\S+)/);
  assert.ok(registered, `the app said what it registered:\n${stderr}`);
  assert.deepEqual(registered.slice(1, 4), ['true', registered[2], '-']);
  assert.notEqual(registered[2], '0');
  const settings = await invokeFrom(page, 'desktop_settings_get');
  assert.deepEqual(settings.value, {
    version: 1, lockOnSessionLock: true, lockOnSuspend: true, appFill: true, shortcut: null, shortcutError: null,
    quickSearch: true, searchShortcut: null, searchShortcutError: null,
  });
  // The quick search's default (Ctrl+Shift+F8) is never registered by a test.
  assert.match(stderr, /\[akari\] appfill: search key registered=false id=0 error=-/);
});

test('Rust asks the vault in main and gets the index (the relay round trip)', { skip: skipVisible }, async () => {
  const from = stderr.length;
  assert.equal(await trayHook(env, 'relay'), 0);
  const answered = await line(/\[akari\] appfill relay: index (.+)/, from);
  assert.equal(answered?.[1].trim(), 'ok locked=false items=1 language=ja');
  assert.ok(!stderr.includes('e2e-secret-password') && !stderr.includes('e2e-user'), 'nothing of the login is written out');
});

let picker = null;

test('the real handler of the plugin runs on the main thread and opens the candidate window quietly', { skip: skipVisible }, async () => {
  const id = /shortcut registered=true id=(\d+)/.exec(stderr)[1];
  const from = stderr.length;
  // The message Windows sends for the registered key; no key is pressed.
  assert.equal(hotkeyEvent(app.pid, id, TEST_KEY), 'ok', 'the plugin has its hidden window');
  const thread = await line(/\[akari\] shortcut: handler on the main thread: (\w+)/, from);
  assert.equal(thread?.[1], 'true', 'finding T-1: the handler is called on the main thread');
  const shown = await line(/\[akari\] appfill: picker shown kind=(\w+) reason=(\w+) detail=(\w+) after_ms=(\d+)/, from);
  assert.deepEqual(shown?.slice(1, 4), ['Info', 'NO_WINDOW', 'NO_FOREGROUND'], `quiet mode never looks at the foreground window:\n${stderr.slice(from)}`);
  shownAfterMs.push(Number(shown[4]));

  assert.equal(await until(() => windowState('picker'), 'visible'), 'visible', 'the candidate window exists (off-screen here)');
  assert.equal(windowState('main'), 'visible', 'main is a separate window and was not touched');
  picker = await findPage(browser, PICKER_PAGE);
  assert.ok(picker, 'its page is picker.html');
  watch(picker, 'picker');
  assert.match(picker.url(), /^https:\/\/tauri\.localhost\/desktop\/picker\/picker\.html$/, 'the same origin as main');

  const view = await invokeFrom(picker, 'appfill_view');
  assert.equal(view.ok, true, JSON.stringify(view));
  assert.deepEqual(
    { kind: view.value.kind, ticket: view.value.ticket, reason: view.value.reason, detail: view.value.detail, rows: view.value.rows, app: view.value.app },
    { kind: 'info', ticket: null, reason: 'NO_WINDOW', detail: 'NO_FOREGROUND', rows: [], app: null },
  );
  assert.deepEqual(view.value.ui, { language: 'ja', theme: 'dark' }, 'language and theme come from Rust when the vault was not asked');
  assert.ok(!JSON.stringify(view.value).includes('e2e-secret-password'));

  // Drawn by Akari's menu in its closed shadow root: one host element, nothing else, no stylesheet.
  await picker.waitForFunction(() => document.documentElement.lastElementChild?.tagName === 'DIV', null, { timeout: 15000 });
  const drawn = await picker.evaluate(() => ({
    lang: globalThis.__akariI18n.lang(),
    sheets: document.styleSheets.length,
    bodyChildren: document.body.children.length,
    services: typeof chrome.storage,
    visible: document.visibilityState,
  }));
  assert.deepEqual(drawn, { lang: 'ja', sheets: 0, bodyChildren: 0, services: 'undefined', visible: drawn.visible });
  // A second press while the notice is up: the old window goes, a new one comes.
  const again = stderr.length;
  assert.equal(await trayHook(env, 'shortcut'), 0, 'the debug hook does what the handler does');
  const second = await line(/picker shown kind=Info reason=NO_WINDOW detail=\w+ after_ms=(\d+)/, again);
  assert.ok(second, stderr.slice(again));
  shownAfterMs.push(Number(second[1]));
  // The page of the window that was destroyed leaves the list first.
  const pickerPages = () => browser.contexts().flatMap((c) => c.pages()).filter((p) => p.url().includes(PICKER_PAGE) && p !== picker).length;
  assert.equal(await until(pickerPages, 1), 1, 'exactly one new candidate window');
  picker = browser.contexts().flatMap((c) => c.pages()).find((p) => p.url().includes(PICKER_PAGE) && p !== picker);
  assert.ok(picker, 'the new candidate window');
  watch(picker, 'picker');
});

test('a window can only call its own commands', { skip: skipVisible }, async () => {
  const refused = async (target, cmd, args) => {
    const res = await invokeFrom(target, cmd, args);
    assert.equal(res.ok, false, `${cmd} must be refused: ${JSON.stringify(res)}`);
    assert.ok(!JSON.stringify(res).includes('e2e-secret-password'), cmd);
    return res;
  };
  // picker: nothing of the vault, the session, the clipboard, the settings, the relay, or any plugin.
  for (const [cmd, args] of [
    ['storage_get', { keys: ['akari.vault'] }],
    ['storage_get_keys', {}],
    ['storage_set', { key: 'akari.settings', value: {} }],
    ['session_get', { key: 'akari.session' }],
    ['session_set', { key: 'akari.session', value: { dek: 'x' } }],
    ['keep_get', {}],
    ['clipboard_copy', { text: 'x', secret: false, clearSeconds: 0 }],
    ['desktop_settings_get', {}],
    ['desktop_settings_set', { patch: { appFill: false } }],
    ['autostart_set', { enabled: true }],
    ['open_external', { url: 'https://example.com' }],
    ['appfill_reply', { reqId: '0'.repeat(32), ok: true, data: { username: 'u', password: 'p' }, error: null }],
    ['plugin:app|version', {}],
    ['plugin:global-shortcut|unregister_all', {}],
    ['plugin:global-shortcut|register', { shortcuts: [SEARCH_KEY], handler: 0 }],
    ['plugin:window|set_always_on_top', { label: 'picker', value: false }],
  ]) await refused(picker, cmd, args);
  const session = await refused(picker, 'session_get', { key: 'akari.session' });
  assert.match(session.message, /not allowed|not found|denied/i, `refused by the capability, before the command runs: ${session.message}`);

  // main: none of the picker's commands, and no plugin command for the shortcut either.
  const ticket = 'a'.repeat(32);
  for (const [cmd, args] of [
    ['appfill_view', {}],
    ['appfill_choose', { ticket, itemId: 'x', kind: 'login' }],
    ['appfill_copy', { ticket, itemId: 'x', field: 'password' }],
    ['appfill_cancel', { ticket: null }],
    ['appfill_layout', { width: 10, height: 10 }],
    ['appfill_drag', {}],
    ['plugin:global-shortcut|unregister_all', {}],
  ]) await refused(page, cmd, args);
  const choose = await refused(page, 'appfill_choose', { ticket, itemId: 'x', kind: 'login' });
  assert.match(choose.message, /not allowed|not found|denied/i, choose.message);

  // What each window is allowed still works after all those refusals.
  assert.equal((await invokeFrom(page, 'storage_get_keys')).ok, true);
  assert.equal((await invokeFrom(picker, 'appfill_view')).value.kind, 'info');
  // Moving the window by its bands: allowed, and it does nothing while no mouse button is down (quiet mode: never).
  assert.equal((await invokeFrom(picker, 'appfill_drag')).ok, true);
  // Inside its own commands the picker gets no further: a notice has no ticket to choose with.
  const noTicket = await invokeFrom(picker, 'appfill_choose', { ticket, itemId: 'x', kind: 'login' });
  assert.deepEqual([noTicket.ok, noTicket.code], [false, 'INVALID_TICKET']);
  const badArgs = await invokeFrom(picker, 'appfill_copy', { ticket: 'short', itemId: 'x', field: 'password' });
  assert.deepEqual([badArgs.ok, badArgs.code], [false, 'INVALID']);
  // A reply nobody asked for, from the window that may send replies: accepted as a call, changes nothing.
  assert.equal((await invokeFrom(page, 'appfill_reply', { reqId: '0'.repeat(32), ok: true, data: { locked: false, items: [] }, error: null })).ok, true);
});

test('the candidate window is clipped to the menu, and Esc (cancel) destroys it', { skip: skipVisible }, async () => {
  const size = await picker.evaluate(() => ({ w: innerWidth, h: innerHeight, scale: devicePixelRatio }));
  assert.deepEqual([size.w, size.h], [360, 720], 'fixed size');
  // The page reported the menu's size and Rust clipped the window to it:
  // the rest of the (transparent) window neither shows nor takes clicks.
  const region = await until(() => appWindow(app.pid, 'region', '-Window', 'picker') !== 'none', true);
  assert.equal(region, true, 'the window has a region');
  const [regionW, regionH] = appWindow(app.pid, 'region', '-Window', 'picker').split(' ').map(Number);
  assert.ok(Math.abs(regionW - 360 * size.scale) <= 1, `the menu is given the window's width (${regionW})`);
  assert.ok(regionH > 20 && regionH <= 720 * 0.6 * size.scale + 1, `as tall as the menu, at most 60% of the window (${regionH})`);
  assert.equal(appWindow(app.pid, 'region'), 'none', 'main is not clipped');
  const before = webviewChildren(app.pid);
  assert.ok(before > 0);
  assert.equal(await cancelPicker(picker), true);
  assert.equal(await until(() => windowState('picker'), 'no-window'), 'no-window', 'destroyed, not hidden');
  assert.equal(windowState('main'), 'visible', 'main stays');
  assert.equal(app.exitCode, null);
  assert.ok(!existsSync(join(dataDir, 'window-state.json')) || !/picker/.test(readFileSync(join(dataDir, 'window-state.json'), 'utf8')), 'not part of the window state');
  picker = null;
});

test('a key that another app holds is refused and not saved; off unregisters; the rule is applied', { skip: skipVisible }, async () => {
  const set = (patch) => invokeFrom(page, 'desktop_settings_set', { patch });
  // Change to another key: registered first, then saved.
  const changed = await set({ shortcut: OTHER_KEY });
  assert.deepEqual([changed.ok, changed.value?.shortcut, changed.value?.shortcutError], [true, OTHER_KEY, null], JSON.stringify(changed));

  // "Another app" (a script) takes a key; the app is asked to use the same one.
  const { child, held } = await holdHotkey(25);
  try {
    assert.equal(held, true, 'the script holds the key');
    const taken = await set({ shortcut: TAKEN_KEY });
    assert.deepEqual([taken.ok, taken.code], [false, 'SHORTCUT_IN_USE'], JSON.stringify(taken));
    const after = (await invokeFrom(page, 'desktop_settings_get')).value;
    assert.deepEqual([after.shortcut, after.shortcutError], [OTHER_KEY, null], 'the key that worked is still the saved one');
    assert.equal(JSON.parse(readFileSync(join(dataDir, 'desktop.json'), 'utf8')).value.shortcut, OTHER_KEY);
  } finally {
    child.kill();
  }

  // Keys the rule refuses never reach the plugin (finding N-8).
  for (const shortcut of ['Ctrl+C', 'Alt+F4', 'Ctrl+Alt+A', 'Ctrl+9', 'F9', 'Ctrl+Shift+L']) {
    const bad = await set({ shortcut });
    assert.deepEqual([bad.ok, bad.code], [false, 'INVALID'], shortcut);
  }

  // Off: no key, and the handler's path does nothing.
  let from = stderr.length;
  assert.equal((await set({ appFill: false })).value.appFill, false);
  assert.ok(await line(/shortcut registered=false id=0 error=-/, from), stderr.slice(from));
  from = stderr.length;
  assert.equal(await trayHook(env, 'shortcut'), 0);
  await sleep(1500);
  assert.equal(windowState('picker'), 'no-window', 'no candidate window while the feature is off');
  assert.ok(!/picker shown/.test(stderr.slice(from)));

  // On again, back to the default (which is the test key here, never Ctrl+Shift+F9).
  from = stderr.length;
  const back = await set({ appFill: true, shortcut: null });
  assert.deepEqual([back.value?.appFill, back.value?.shortcut, back.value?.shortcutError], [true, null, null], JSON.stringify(back));
  assert.ok(await line(/shortcut registered=true id=\d+ error=-/, from));
});

test('the settings page shows the key and takes a new one from a key press', { skip: skipVisible }, async () => {
  const opened = await page.evaluate(async () => {
    const box = document.createElement('div');
    box.id = 'e2eDesktopSettings';
    document.body.append(box);
    await globalThis.__akariPlatform.settingsPage.open(box);
    return { key: box.querySelector('.kbd')?.textContent, field: !!box.querySelector('input.field'), reset: box.querySelector('.btn-mini')?.disabled };
  });
  assert.deepEqual(opened, { key: 'Ctrl+Shift+F9', field: true, reset: true }, 'the default key is shown; nothing to reset');
  // The page shows the stored value. The real default is not registered in this test; only the label says so.
  const press = (code, mods) => page.evaluate(([c, m]) => {
    const input = document.querySelector('#e2eDesktopSettings input.field');
    input.dispatchEvent(new KeyboardEvent('keydown', { code: c, key: c, bubbles: true, cancelable: true, ...m }));
  }, [code, mods]);
  await press('KeyC', { ctrlKey: true });
  await page.waitForFunction(() => !document.querySelector('#e2eDesktopSettings .set-warn[role="alert"]').hidden);
  assert.match(await page.textContent('#e2eDesktopSettings .set-warn[role="alert"]'), /このキーは使えません（Ctrl\+C）/);
  await press('F23', { ctrlKey: true, shiftKey: true, altKey: true });
  await page.waitForFunction((key) => document.querySelector('#e2eDesktopSettings .kbd').textContent === key, OTHER_KEY);
  assert.equal((await invokeFrom(page, 'desktop_settings_get')).value.shortcut, OTHER_KEY);
  assert.equal(await page.evaluate(() => document.querySelector('#e2eDesktopSettings .set-warn[role="alert"]').hidden), true);
  await page.evaluate(() => document.querySelector('#e2eDesktopSettings .btn-mini').click());
  await page.waitForFunction(() => document.querySelector('#e2eDesktopSettings .kbd').textContent === 'Ctrl+Shift+F9');
  assert.equal((await invokeFrom(page, 'desktop_settings_get')).value.shortcut, null, 'back to the default');
  await page.evaluate(() => document.getElementById('e2eDesktopSettings').remove());
});

/**
 * Akari's menu in the candidate window, measured in CSS pixels. It lives in
 * a closed shadow root, which DevTools can see into and the page cannot.
 */
async function menuBox(target) {
  const cdp = await target.context().newCDPSession(target);
  try {
    const isMenu = (n) => {
      const i = (n.attributes ?? []).indexOf('class');
      return i >= 0 && n.attributes[i + 1].split(/\s+/).includes('menu');
    };
    const find = (n) => (isMenu(n) ? n : [...(n.children ?? []), ...(n.shadowRoots ?? [])].map(find).find(Boolean) ?? null);
    let node = null;
    for (const deadline = Date.now() + 15000; !node && Date.now() < deadline; await sleep(200)) {
      node = find((await cdp.send('DOM.getDocument', { depth: -1, pierce: true })).root);
    }
    assert.ok(node, 'the menu is drawn');
    const { object } = await cdp.send('DOM.resolveNode', { nodeId: node.nodeId });
    const { result } = await cdp.send('Runtime.callFunctionOn', {
      objectId: object.objectId,
      returnByValue: true,
      functionDeclaration: `function () {
        // Layout sizes: not moved by the menu's opening animation (translateY).
        const path = this.querySelector('.app-sub');
        return { left: this.offsetLeft, top: this.offsetTop, width: this.offsetWidth,
          scrollWidth: this.scrollWidth, clientWidth: this.clientWidth, longest: path ? path.textContent.length : 0 };
      }`,
    });
    return result.value;
  } finally {
    await cdp.detach().catch(() => {});
  }
}

/** The page of the candidate window that is open now. */
async function pickerPage() {
  const open = () => browser.contexts().flatMap((c) => c.pages()).filter((p) => p.url().includes(PICKER_PAGE) && !p.isClosed());
  assert.equal(await until(() => open().length, 1), 1, 'one candidate window is open');
  const found = open()[0];
  watch(found, 'picker');
  return found;
}

/**
 * The debug hook, as if the shortcut was pressed with the test's own window
 * in front. Only while that window counts as not responding: Akari then stops
 * before UI Automation. With a window that responds it would go on and read
 * the focused field of whatever the person at the PC is using.
 */
async function pressOn(hwnd) {
  assert.equal(windowIsHung(hwnd), 'hung', 'the test window does not respond (checked right before the press)');
  return trayHook(env, 'shortcut', [`--akari-test-window=${hwnd}`]);
}
let hung = null;

test('an app that does not respond gets the copy hint; nothing is copied or filled while the window is not in front', { skip: skipVisible }, async () => {
  hung = await hungWindow(240);
  helpers.push(hung.child);
  assert.ok(hung.hwnd, 'the test window exists (off screen, never activated)');
  // Windows calls a window "not responding" after five seconds.
  assert.equal(await until(() => windowIsHung(hung.hwnd), 'hung', 20000, 1000), 'hung');

  const from = stderr.length;
  assert.equal(await pressOn(hung.hwnd), 0);
  const shown = await line(/picker shown kind=(\w+) reason=(\w+) detail=(\w+)/, from, 30000);
  assert.deepEqual(shown?.slice(1, 4), ['Copy', 'HUNG', 'HUNG_WINDOW'], `stopped before UI Automation was asked anything:\n${stderr.slice(from)}`);
  picker = await pickerPage();
  const view = (await invokeFrom(picker, 'appfill_view')).value;
  assert.deepEqual([view.kind, view.reason, view.detail, view.field], ['copy', 'HUNG', 'HUNG_WINDOW', null]);
  assert.match(view.ticket, /^[0-9a-f]{32}$/);
  assert.match(view.app.path, /powershell\.exe$/i, 'the app is the script that owns the window');
  assert.ok(view.app.name);
  assert.equal(view.rows.length, 1);
  assert.deepEqual(
    { title: view.rows[0].title, username: view.rows[0].username, host: view.rows[0].host, hasPassword: view.rows[0].hasPassword, hasTotp: view.rows[0].hasTotp, match: view.rows[0].match },
    { title: 'E2E Login', username: 'e2e-user', host: 'example.com', hasPassword: true, hasTotp: false, match: null },
  );
  assert.ok(!JSON.stringify(view).includes('e2e-secret-password'), 'the candidate window never gets a secret');
  const itemId = view.rows[0].id;
  // A header with a long path: the menu stays inside the window instead of growing with the path.
  const box = await menuBox(picker);
  assert.deepEqual({ left: box.left, top: box.top, width: box.width }, { left: 0, top: 0, width: 360 }, 'the window\'s corner and width');
  assert.ok(box.scrollWidth <= box.clientWidth, `nothing inside runs past its right edge (${box.scrollWidth} > ${box.clientWidth})`);
  assert.ok(box.longest > 0, 'the header has the app\'s path');

  // The real checks in Rust: the window must be the foreground window, for half a second.
  const copy = await invokeFrom(picker, 'appfill_copy', { ticket: view.ticket, itemId, field: 'password' });
  assert.deepEqual([copy.ok, copy.code, copy.message], [false, 'TOO_EARLY', 'PICKER_NOT_FOREGROUND']);
  const fill = await invokeFrom(picker, 'appfill_choose', { ticket: view.ticket, itemId, kind: 'login' });
  assert.deepEqual([fill.ok, fill.code, fill.message], [false, 'INVALID_TICKET', 'WRONG_MODE'], 'a copy ticket never fills');
  const wrong = await invokeFrom(picker, 'appfill_copy', { ticket: 'f'.repeat(32), itemId, field: 'password' });
  assert.deepEqual([wrong.ok, wrong.code], [false, 'INVALID_TICKET']);
  const unlisted = await invokeFrom(picker, 'appfill_copy', { ticket: view.ticket, itemId: 'not-in-the-list', field: 'password' });
  assert.deepEqual([unlisted.ok, unlisted.code, unlisted.message], [false, 'INVALID_TICKET', 'UNKNOWN_ITEM']);

  // A second press while the list is up is ignored; the list and its ticket stay.
  const again = stderr.length;
  assert.equal(await pressOn(hung.hwnd), 0);
  assert.ok(await line(/shortcut ignored/, again), stderr.slice(again));
  assert.equal((await invokeFrom(picker, 'appfill_view')).value.ticket, view.ticket);
  assert.equal(await cancelPicker(picker, view.ticket), true);
  assert.equal(await until(() => windowState('picker'), 'no-window'), 'no-window');
  picker = null;
});

test('the quick search: its own key, every login for copying only, the same key closes it', { skip: skipVisible }, async () => {
  const set = (patch) => invokeFrom(page, 'desktop_settings_set', { patch });
  // The same key as the other shortcut is refused before anything is registered or saved.
  const same = await set({ searchShortcut: 'Ctrl+Shift+F9' });
  assert.deepEqual([same.ok, same.code], [false, 'SHORTCUT_SAME'], JSON.stringify(same));
  let from = stderr.length;
  const chosen = await set({ searchShortcut: SEARCH_KEY });
  assert.deepEqual([chosen.ok, chosen.value?.searchShortcut, chosen.value?.searchShortcutError], [true, SEARCH_KEY, null], JSON.stringify(chosen));
  const registered = await line(/search key registered=true id=(\d+) error=-/, from);
  assert.ok(registered, stderr.slice(from));

  // The message Windows sends for that key; no key is pressed.
  from = stderr.length;
  assert.equal(hotkeyEvent(app.pid, registered[1], SEARCH_KEY), 'ok');
  assert.equal((await line(/\[akari\] search: handler on the main thread: (\w+)/, from))?.[1], 'true', 'the plugin\'s handler tells the two keys apart');
  const shown = await line(/picker shown kind=(\w+) reason=(\S+) detail=(\S+) after_ms=(\d+)/, from, 30000);
  assert.deepEqual(shown?.slice(1, 4), ['Search', '-', '-'], stderr.slice(from));
  shownAfterMs.push(Number(shown[4]));
  picker = await pickerPage();
  const view = (await invokeFrom(picker, 'appfill_view')).value;
  assert.deepEqual([view.kind, view.app, view.field, view.reason, view.linkable], ['search', null, null, null, false], 'nothing about an app');
  assert.match(view.ticket, /^[0-9a-f]{32}$/);
  assert.deepEqual(view.rows.map((r) => r.title), ['E2E Login']);
  assert.ok(!JSON.stringify(view).includes('e2e-secret-password'), 'the window never gets a secret');
  const itemId = view.rows[0].id;
  // Rust's guards: not in front (never, in quiet mode), so nothing is copied; a search ticket never fills.
  const copy = await invokeFrom(picker, 'appfill_copy', { ticket: view.ticket, itemId, field: 'username' });
  assert.deepEqual([copy.ok, copy.code, copy.message], [false, 'TOO_EARLY', 'PICKER_NOT_FOREGROUND']);
  const fill = await invokeFrom(picker, 'appfill_choose', { ticket: view.ticket, itemId, kind: 'login' });
  assert.deepEqual([fill.ok, fill.code, fill.message], [false, 'INVALID_TICKET', 'WRONG_MODE']);
  // Drawn with Akari's menu: the window's name on top, the search field, the row.
  const box = await menuBox(picker);
  assert.deepEqual({ left: box.left, top: box.top, width: box.width }, { left: 0, top: 0, width: 360 });

  // The fill key while the search is up: ignored, the search stays.
  from = stderr.length;
  assert.equal(await trayHook(env, 'shortcut'), 0);
  assert.ok(await line(/shortcut ignored/, from), stderr.slice(from));
  assert.equal((await invokeFrom(picker, 'appfill_view')).value.ticket, view.ticket);
  // The search key again closes it.
  from = stderr.length;
  assert.equal(await trayHook(env, 'search'), 0);
  assert.ok(await line(/search closed by its key/, from), stderr.slice(from));
  assert.equal(await until(() => windowState('picker'), 'no-window'), 'no-window');
  picker = null;

  // Off: the key goes, and the hook does nothing.
  from = stderr.length;
  assert.equal((await set({ quickSearch: false })).value?.quickSearch, false);
  assert.ok(await line(/search key registered=false id=0 error=-/, from), stderr.slice(from));
  assert.equal(await trayHook(env, 'search'), 0);
  await sleep(1500);
  assert.equal(windowState('picker'), 'no-window', 'no search window while it is off');
  assert.ok(!/picker shown/.test(stderr.slice(from)));
  assert.equal((await set({ quickSearch: true })).ok, true);
});

/** Locks through the tray and closes the window: locked and hidden, so main is destroyed. */
async function lockAndHide() {
  await detach();
  assert.equal(await trayHook(env, 'lock'), 0);
  await sleep(1500);
  if (windowState('main') !== 'no-window') appWindow(app.pid, 'close');
  assert.equal(await until(() => windowState('main'), 'no-window', 20000), 'no-window', 'locked and hidden: no main window');
  assert.equal(await until(() => webviewChildren(app.pid), 0, 20000), 0);
}

async function unlockThroughTheLockScreen() {
  await page.waitForSelector('#gate.on[data-mode="lock"]', { timeout: 30000 });
  await page.fill('#lockInput', MASTER);
  await page.press('#lockInput', 'Enter');
  await page.waitForSelector('#app[data-phase="main"] .row', { timeout: 30000 });
}

test('locked: the lock screen comes with the note; unlocking brings the candidates and hides main again', { skip: skipVisible }, async () => {
  await lockAndHide();
  const from = stderr.length;
  assert.equal(await pressOn(hung.hwnd), 0);
  assert.ok(await line(/\[akari\] appfill: needs unlock/, from, 30000), stderr.slice(from));
  assert.equal(await until(() => windowState('main'), 'visible', 30000), 'visible', 'main is created and shown for the unlock');
  assert.equal(windowState('picker'), 'no-window', 'no candidates before the unlock');
  await attach();
  await page.waitForSelector('#gate.on[data-mode="lock"]', { timeout: 30000 });
  const note = await page.textContent('#lockStatus');
  // A target that was stopped before it was identified (only copying is offered) is not named.
  assert.equal(note, '候補を出すには、ロックを解除してください', 'the lock screen says why it is there');
  assert.equal(await page.evaluate(() => globalThis.__akariPlatform.lockNote()), note);

  await unlockThroughTheLockScreen();
  const shown = await line(/picker shown kind=(\w+) reason=(\w+)/, from, 30000);
  assert.deepEqual(shown?.slice(1, 3), ['Copy', 'HUNG'], stderr.slice(from));
  picker = await pickerPage();
  const view = (await invokeFrom(picker, 'appfill_view')).value;
  assert.deepEqual([view.kind, view.rows.length, view.rows[0].title], ['copy', 1, 'E2E Login']);
  assert.equal(await until(() => windowState('main'), 'hidden'), 'hidden', 'main was not on screen before the shortcut, so it goes back');
  assert.equal(await page.evaluate(() => globalThis.__akariPlatform.lockNote()), null, 'the note is gone with the wait');
  assert.equal(await cancelPicker(picker, view.ticket), true);
  assert.equal(await until(() => windowState('picker'), 'no-window'), 'no-window');
  picker = null;
});

test('locked: the quick search waits behind the lock screen with its own note, and a lock ends it', { skip: skipVisible }, async () => {
  await lockAndHide();
  const from = stderr.length;
  assert.equal(await trayHook(env, 'search'), 0);
  assert.ok(await line(/\[akari\] appfill: needs unlock/, from, 30000), stderr.slice(from));
  assert.equal(await until(() => windowState('main'), 'visible', 30000), 'visible');
  assert.equal(windowState('picker'), 'no-window', 'no list before the unlock');
  await attach();
  await page.waitForSelector('#gate.on[data-mode="lock"]', { timeout: 30000 });
  assert.equal(await page.textContent('#lockStatus'), '検索するには、ロックを解除してください');

  await unlockThroughTheLockScreen();
  const shown = await line(/picker shown kind=(\w+)/, from, 30000);
  assert.equal(shown?.[1], 'Search', stderr.slice(from));
  picker = await pickerPage();
  const view = (await invokeFrom(picker, 'appfill_view')).value;
  assert.deepEqual([view.kind, view.rows.length], ['search', 1]);
  assert.equal(await until(() => windowState('main'), 'hidden'), 'hidden', 'main goes back where it was');
  assert.equal(await trayHook(env, 'lock'), 0);
  assert.equal(await until(() => windowState('picker'), 'no-window'), 'no-window', 'the search goes with the lock');
  picker = null;
});

test('locked: closing the lock screen instead of unlocking ends the wait', { skip: skipVisible }, async () => {
  await lockAndHide();
  const from = stderr.length;
  assert.equal(await pressOn(hung.hwnd), 0);
  assert.ok(await line(/\[akari\] appfill: needs unlock/, from, 30000));
  assert.equal(await until(() => windowState('main'), 'visible', 30000), 'visible');
  await sleep(1500);
  appWindow(app.pid, 'close');
  assert.equal(await until(() => windowState('main'), 'no-window', 20000), 'no-window');

  // Opened again by hand and unlocked: the old request is gone, and so is its note.
  assert.equal(await trayHook(env, 'open'), 0);
  assert.equal(await until(() => windowState('main'), 'visible', 30000), 'visible');
  await attach();
  await page.waitForSelector('#gate.on[data-mode="lock"]', { timeout: 30000 });
  assert.ok(!(await page.textContent('#lockStatus')).includes('入力するには'), 'an ordinary lock screen');
  await unlockThroughTheLockScreen();
  await sleep(2500);
  assert.equal(windowState('picker'), 'no-window', 'nothing happens after the unlock');
  assert.ok(!/picker shown/.test(stderr.slice(from)));
  assert.equal(windowState('main'), 'visible', 'and main stays, as the user opened it');
});

test('locked: the relay answers "locked" without a page; the lock ends an open candidate window', { skip: skipVisible }, async () => {
  let from = stderr.length;
  assert.equal(await trayHook(env, 'shortcut'), 0);
  assert.ok(await line(/picker shown kind=Info/, from));
  assert.equal(await until(() => windowState('picker'), 'visible'), 'visible');
  // Tray "Lock": the page locks; every lock path tells the coordinator.
  assert.equal(await trayHook(env, 'lock'), 0);
  assert.equal(await until(() => windowState('picker'), 'no-window'), 'no-window', 'the candidate window goes with the lock');
  from = stderr.length;
  assert.equal(await trayHook(env, 'relay'), 0);
  const answered = await line(/\[akari\] appfill relay: index (.+)/, from);
  assert.equal(answered?.[1].trim(), 'ok locked=true items=0 language=', 'Rust knows it is locked and does not ask the page');
});

test('with no main window, the relay has it created hidden, gets the answer, and leaves it hidden', { skip: skipVisible }, async () => {
  // "Never lock": keep.bin opens the vault without the password, so the vault is not locked while no page exists.
  assert.equal((await send({ type: 'vault/unlock', masterPassword: MASTER })).ok, true);
  assert.equal((await send({ type: 'settings/set', patch: { autoLockMinutes: -1 }, masterPassword: MASTER })).ok, true);
  assert.ok(existsSync(join(dataDir, 'keep.bin')));
  await quit();

  start(['--minimized']);
  await sleep(3000);
  assert.equal(windowState('main'), 'no-window', 'started in the tray: no window');
  assert.equal(webviewChildren(app.pid), 0);

  // Measurement: the candidate window when no WebView2 process is running yet.
  const cold = stderr.length;
  assert.equal(await trayHook(env, 'shortcut'), 0);
  const shown = await line(/picker shown kind=Info reason=NO_WINDOW detail=\w+ after_ms=(\d+)/, cold, 30000);
  assert.ok(shown, `the candidate window does not need main:\n${stderr.slice(cold)}`);
  coldShownAfterMs = Number(shown[1]);
  assert.equal(windowState('main'), 'no-window', 'a notice does not create main');
  browser = await connectCDP(PORT);
  const notice = await findPage(browser, PICKER_PAGE);
  assert.ok(notice);
  assert.equal(await cancelPicker(notice), true);
  assert.equal(await until(() => windowState('picker'), 'no-window'), 'no-window');
  await detach();
  assert.equal(await until(() => webviewChildren(app.pid), 0, 20000), 0, 'and no WebView2 process stays behind');

  const from = stderr.length;
  const asked = Date.now();
  assert.equal(await trayHook(env, 'relay'), 0);
  const answered = await line(/\[akari\] appfill relay: index (.+)/, from, 30000);
  assert.equal(answered?.[1].trim(), 'ok locked=false items=1 language=ja', `the hidden page answered:\n${stderr.slice(from)}`);
  assert.ok(Date.now() - asked < 16000, 'within the limits (10 s to come up, 5 s to answer)');
  assert.equal(windowState('main'), 'hidden', 'created, never shown, left hidden');
  assert.equal(windowState('picker'), 'no-window');
  // A second request finds the page there.
  const again = stderr.length;
  assert.equal(await trayHook(env, 'relay'), 0);
  assert.equal((await line(/\[akari\] appfill relay: index (.+)/, again))?.[1].trim(), 'ok locked=false items=1 language=ja');
  assert.equal(windowState('main'), 'hidden');
  await quit();
});

test('no CSP violations, console errors or IPC fallbacks in either window', { skip: skipVisible }, () => {
  assert.deepEqual(problems, []);
  console.log(`# candidate window shown ${shownAfterMs.join(' ms, ')} ms after the shortcut's handler with main open, `
    + `${coldShownAfterMs} ms with no WebView2 process running (quiet mode: off-screen, not activated)`);
});
