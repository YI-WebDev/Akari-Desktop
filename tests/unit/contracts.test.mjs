// The desktop repeats a few names from Akari (storage keys, alarm names). If
// Akari changes or adds one, these tests fail instead of the app failing at
// run time (review C-8).

import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

const root = resolve(dirname(fileURLToPath(import.meta.url)), '..', '..');
const akariSrc = join(root, 'vendor', 'akari', 'extension', 'src');
const read = (...p) => readFileSync(join(root, ...p), 'utf8');

/** `pub const NAME: &str = "value";` from a Rust file. */
function rustConsts(file) {
  return Object.fromEntries([...read(file).matchAll(/pub const (\w+): &str = "([^"]*)";/g)].map((m) => [m[1], m[2]]));
}

test('every Akari storage key has a home on the desktop', async () => {
  const keys = await import(pathToFileURL(join(akariSrc, 'shared', 'storage-keys.js')).href);
  const store = rustConsts('crates/akari-store/src/lib.rs');
  const session = rustConsts('src-tauri/src/session.rs');
  const shimKeep = /const KEEP_KEY = '([^']+)'/.exec(read('desktop/shim/chrome.js'))?.[1];

  const homes = new Map([
    // chrome.storage.local -> akari-store (allowlist)
    [keys.VAULT_KEY, store.VAULT_KEY],
    [keys.SETTINGS_KEY, store.SETTINGS_KEY],
    [keys.BACKUP_KEY, store.BACKUP_KEY],
    [keys.ATTACHMENT_KEY_PREFIX, store.ATTACHMENT_KEY_PREFIX],
    // akari.keep -> keep_* commands, routed by the shim
    [keys.KEEP_KEY, shimKeep],
    // chrome.storage.session -> Rust session
    [keys.SESSION_KEY, session.SESSION_KEY],
    [keys.SWEPT_KEY, session.SWEPT_KEY],
  ]);
  for (const [akariValue, desktopValue] of homes) assert.equal(desktopValue, akariValue);
  const exported = Object.entries(keys).filter(([, v]) => typeof v === 'string').map(([, v]) => v).sort();
  assert.deepEqual(exported, [...homes.keys()].sort(), 'Akari added or removed a storage key: give it a home in Rust and the shim');
});

test('the auto-lock alarm name matches Akari', () => {
  const akariAlarm = /export const AUTOLOCK_ALARM = '([^']+)'/.exec(readFileSync(join(akariSrc, 'background', 'vault-service.js'), 'utf8'))?.[1];
  assert.ok(akariAlarm);
  assert.equal(rustConsts('src-tauri/src/alarms.rs').AUTOLOCK_ALARM, akariAlarm);
});

function desktopAlarmNames(source) {
  const timer = /^function cleanupTimer\(alarms\) \{[\s\S]*?^\}/m.exec(source);
  const fallback = timer && /const name = typeof alarms\?\.get === 'function' \? '[^']+' : (\w+);/.exec(timer[0])?.[1];
  return [...source.matchAll(/\balarms\.create\s*\(\s*([^,\n)]+)/g)].map((m) => {
    const name = m[1].trim();
    if (fallback && name === 'name' && m.index >= timer.index && m.index < timer.index + timer[0].length) return fallback;
    return name;
  });
}

test('alarm checks reject unknown names, literals and changed Desktop fallbacks', () => {
  const src = "function cleanupTimer(alarms) {\n  const name = typeof alarms?.get === 'function' ? 'browser' : OTHER;\n  alarms.create(name, {});\n}\n";
  assert.deepEqual(desktopAlarmNames(src + "alarms.create('other', {}); alarms.create(name, {});"), ['OTHER', "'other'", 'name']);
});

test('every chrome.alarms name Akari creates in the services the desktop loads is allowed in Rust', () => {
  const vs = readFileSync(join(akariSrc, 'background', 'vault-service.js'), 'utf8');
  const created = desktopAlarmNames(vs);
  assert.deepEqual([...new Set(created)], ['AUTOLOCK_ALARM'], 'vault-service creates a new alarm: allow it in src-tauri/src/alarms.rs');
});

// ---- filling another app (phase 4) ---------------------------------------

test('the half second before a choice counts is the same in the menu of Akari and in the crate', () => {
  const ms = Number(/const VISIBLE_MS = (\d+);/.exec(readFileSync(join(akariSrc, 'content', 'shadow-ui.js'), 'utf8'))?.[1]);
  const rust = Number(/pub const VISIBLE_FOR: Duration = Duration::from_millis\((\d+)\);/.exec(read('crates/akari-appfill/src/ticket.rs'))?.[1]);
  assert.equal(ms, 500);
  assert.equal(rust, ms, 'shadow-ui.js VISIBLE_MS and ticket.rs VISIBLE_FOR must stay equal');
});

test('the candidate window is sized for the 60vh limit of the menu', () => {
  const css = readFileSync(join(akariSrc, 'content', 'shadow-ui.js'), 'utf8');
  assert.match(css, /\.menu \{[^}]*max-height: 60vh;/, 'Akari changed the height limit of the menu: adjust MENU_MAX_RATIO in picker.rs');
  assert.match(read('src-tauri/src/picker.rs'), /const MENU_MAX_RATIO: f64 = 0\.6;/);
});

test('Rust and the page allow the same four requests', async () => {
  const rust = /pub const ALLOWED: \[&str; 4\] = \[([^\]]+)\];/.exec(read('src-tauri/src/relay.rs'))?.[1].match(/"([^"]+)"/g).map((s) => s.slice(1, -1));
  const page = /export const REQUESTS = Object\.freeze\(\[([^\]]+)\]\);/.exec(read('desktop/shim/appfill-service.js'))?.[1].match(/'([^']+)'/g).map((s) => s.slice(1, -1));
  assert.deepEqual(rust, ['appfill/index', 'appfill/secret', 'appfill/used', 'appfill/link']);
  assert.deepEqual(page, rust);
  const { MSG } = await import(pathToFileURL(join(akariSrc, 'shared', 'messages.js')).href);
  assert.equal(MSG.VAULT_LINK_APP, 'vault/linkApp', 'the link is saved through this Akari message');
  assert.ok(!Object.values(MSG).some((t) => typeof t === 'string' && t.startsWith('appfill/')), 'Akari has no appfill message; the names belong to the desktop');
});

test('each window is granted only its own commands, and every command is granted once', () => {
  const caps = Object.fromEntries(['main', 'picker'].map((name) => [name, JSON.parse(read('src-tauri/capabilities', `${name}.json`))]));
  assert.deepEqual(JSON.parse(read('src-tauri/tauri.conf.json')).app.security.capabilities, ['main', 'picker'], 'tauri.conf.json names its capabilities');
  assert.deepEqual(caps.main.windows, ['main']);
  assert.deepEqual(caps.picker.windows, [/pub const PICKER_LABEL: &str = "([^"]+)";/.exec(read('crates/akari-appfill/src/ticket.rs'))?.[1]]);
  assert.deepEqual(caps.picker.windows, ['picker']);

  const forPicker = ['allow-appfill-view', 'allow-appfill-subscribe', 'allow-appfill-choose', 'allow-appfill-copy', 'allow-appfill-cancel', 'allow-appfill-layout', 'allow-appfill-drag'];
  assert.deepEqual(caps.picker.permissions, forPicker, 'nothing else: no storage, session, clipboard, core or plugin permission');
  for (const p of forPicker) assert.ok(!caps.main.permissions.includes(p), `main must not have ${p}`);
  assert.ok(caps.main.permissions.includes('allow-appfill-reply'));
  assert.ok(![...caps.main.permissions, ...caps.picker.permissions].some((p) => /global-shortcut/.test(p)), 'the shortcut plugin is used from Rust only');

  // build.rs declares the commands, main.rs registers them, a capability grants each.
  const declared = [...read('src-tauri/build.rs').matchAll(/^\s+"(\w+)",$/gm)].map((m) => m[1]);
  const registered = [...read('src-tauri/src/main.rs').matchAll(/^\s+(?:commands|appfill_commands)::(\w+),$/gm)].map((m) => m[1]);
  const granted = [...caps.main.permissions, ...caps.picker.permissions].filter((p) => p.startsWith('allow-')).map((p) => p.slice(6).replaceAll('-', '_'));
  assert.deepEqual([...declared].sort(), [...registered].sort(), 'build.rs and the invoke handler list the same commands');
  assert.deepEqual([...granted].sort(), [...declared].sort(), 'every command is granted to exactly one window');
  assert.equal(new Set(granted).size, granted.length);
});

test('the shortcut rule of the settings page is the rule Rust applies', async () => {
  const { DEFAULT_SHORTCUT, DEFAULT_SEARCH_SHORTCUT, isValidShortcut, shortcutFromEvent } = await import(pathToFileURL(join(root, 'desktop', 'views', 'shortcut-rule.js')).href);
  const rust = read('crates/akari-store/src/desktop.rs');
  assert.equal(DEFAULT_SHORTCUT, /pub const DEFAULT_SHORTCUT: &str = "([^"]+)";/.exec(rust)?.[1]);
  assert.equal(DEFAULT_SHORTCUT, 'Ctrl+Shift+F9');
  assert.equal(DEFAULT_SEARCH_SHORTCUT, /pub const DEFAULT_SEARCH_SHORTCUT: &str = "([^"]+)";/.exec(rust)?.[1]);
  assert.equal(DEFAULT_SEARCH_SHORTCUT, 'Ctrl+Shift+F8');
  assert.ok(isValidShortcut(DEFAULT_SEARCH_SHORTCUT) && DEFAULT_SEARCH_SHORTCUT !== DEFAULT_SHORTCUT);
  // The lists of the Rust test (`cargo test` holds them against the Rust rule).
  const rules = rust.slice(rust.indexOf('fn shortcut_rules()'));
  const list = (name) => [...(new RegExp(`for ${name} in \\[([\\s\\S]*?)\\] \\{`).exec(rules)?.[1] ?? '').matchAll(/"([^"]*)"/g)].map((m) => m[1]);
  const [ok, bad] = [list('ok'), list('bad')];
  assert.ok(ok.length >= 10 && bad.length >= 30, `${ok.length} allowed and ${bad.length} refused keys found in desktop.rs`);
  for (const key of ok) assert.equal(isValidShortcut(key), true, key);
  for (const key of bad) assert.equal(isValidShortcut(key), false, JSON.stringify(key));
  // Every combination, against a second statement of the rule (APP-FILL.md §12.4).
  for (const mods of ['', 'Ctrl+', 'Shift+', 'Alt+', 'Ctrl+Shift+', 'Ctrl+Alt+', 'Shift+Alt+', 'Ctrl+Shift+Alt+']) {
    const [ctrl, shift, alt] = ['Ctrl', 'Shift', 'Alt'].map((m) => mods.includes(m));
    for (const key of [...'ABCLXZ0159', ...Array.from({ length: 26 }, (_, i) => `F${i}`)]) {
      const fkey = key.length > 1;
      const n = Number(key.slice(1));
      const expected = fkey
        ? (ctrl || alt) && ((n >= 1 && n <= 11) || (n >= 13 && n <= 24)) && !(n === 4 && !(ctrl && alt))
        : shift && ctrl !== alt && !(ctrl && key === 'L');
      assert.equal(isValidShortcut(mods + key), expected, mods + key);
    }
  }
  // A key press becomes the spelling desktop.json uses, by the physical key.
  const press = (code, mods = {}) => shortcutFromEvent({ code, ctrlKey: false, shiftKey: false, altKey: false, metaKey: false, ...mods });
  assert.equal(press('F9', { ctrlKey: true, shiftKey: true }), 'Ctrl+Shift+F9');
  assert.equal(press('KeyK', { shiftKey: true, altKey: true }), 'Shift+Alt+K');
  assert.equal(press('Digit5', { ctrlKey: true, shiftKey: true }), 'Ctrl+Shift+5');
  assert.equal(press('F9', { ctrlKey: true, metaKey: true }), null, 'no Windows key');
  for (const code of ['Space', 'Semicolon', 'Numpad1', 'Enter', 'Tab', 'ArrowLeft', '']) assert.equal(press(code, { ctrlKey: true }), null, code);
});

test('the copies Rust keeps of the default settings of Akari match Akari', async () => {
  const { DEFAULT_SETTINGS } = await import(pathToFileURL(join(akariSrc, 'shared', 'messages.js')).href);
  const rust = read('src-tauri/src/commands.rs');
  assert.equal(Number(/pub const DEFAULT_CLIPBOARD_CLEAR_SECONDS: f64 = ([\d.]+);/.exec(rust)?.[1]), DEFAULT_SETTINGS.clipboardClearSeconds);
  assert.equal(/pub const DEFAULT_LANGUAGE: &str = "([^"]+)";/.exec(rust)?.[1], DEFAULT_SETTINGS.language);
  assert.equal(/pub const DEFAULT_THEME: &str = "([^"]+)";/.exec(rust)?.[1], DEFAULT_SETTINGS.theme);
});
