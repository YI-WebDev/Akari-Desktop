// Runs the built shim (dist/desktop/shim) and the real Akari vault-service in
// Node, with a fake Tauri IPC that behaves like the Rust commands.
// Covers the phase 1 goal at the service level: create, lock, unlock, add,
// edit and delete items through chrome.runtime.sendMessage.

import { test, before } from 'node:test';
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { readFileSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import vm from 'node:vm';

const root = resolve(dirname(fileURLToPath(import.meta.url)), '..', '..');
const dist = join(root, 'dist');
const ORIGIN = 'https://tauri.localhost';
const PASSWORD = 'correct horse battery staple';

const backend = {
  store: new Map(),
  keep: null,
  session: new Map(),
  alarms: new Map(),
  calls: [],
  clipboardClears: [],
  send: null,
};
const copy = (v) => (v === undefined ? undefined : JSON.parse(JSON.stringify(v)));
const fail = (code, message) => Object.assign(new Error(message), { code });

function fakeInvoke(cmd, args = {}) {
  backend.calls.push(cmd);
  args = copy(args);
  switch (cmd) {
    case 'plugin:app|version': return '0.1.0';
    case 'storage_get': {
      if (!Array.isArray(args.keys)) throw fail('INVALID', 'keys');
      const out = {};
      for (const k of args.keys) if (backend.store.has(k)) out[k] = copy(backend.store.get(k));
      return out;
    }
    case 'storage_get_keys': return [...backend.store.keys()];
    case 'storage_set':
      if (args.key === 'akari.keep' || args.key.startsWith('akari.session')) throw fail('INVALID', 'key');
      backend.store.set(args.key, args.value);
      return { rev: 1 };
    case 'storage_remove':
      for (const k of args.keys) backend.store.delete(k);
      return null;
    case 'keep_get': return backend.keep ? { dek: backend.keep } : null;
    case 'keep_set': backend.keep = args.dek; return null;
    case 'keep_remove': backend.keep = null; return null;
    case 'session_get': return backend.session.has(args.key) ? copy(backend.session.get(args.key)) : null;
    case 'session_set': backend.session.set(args.key, args.value); return null;
    case 'session_remove': backend.session.delete(args.key); return null;
    case 'alarm_create': backend.alarms.set(args.name, args.delayMs); return null;
    case 'alarm_clear': return backend.alarms.delete(args.name);
    case 'open_external': backend.opened = args.url; return null;
    case 'clipboard_schedule_clear': backend.clipboardClears.push(args.seconds); return null;
    case 'events_subscribe': return null;
    default: throw fail('INTERNAL', `unknown command ${cmd}`);
  }
}

const callbacks = new Map();
let nextCallback = 1;
let MSG;
let ERR;
let chrome;

before(async () => {
  execFileSync(process.execPath, [join(root, 'scripts', 'build-frontend.mjs'), '--allow-dirty'], { stdio: 'pipe' });

  globalThis.window = globalThis;
  globalThis.location = { href: `${ORIGIN}/src/popup/popup.html`, origin: ORIGIN };
  globalThis.document = { currentScript: { src: pathToFileURL(join(dist, 'desktop', 'shim', 'chrome.js')).href } };
  globalThis.__TAURI_INTERNALS__ = {
    transformCallback(cb) {
      const id = nextCallback++;
      callbacks.set(id, cb);
      return id;
    },
    unregisterCallback(id) { callbacks.delete(id); },
    async invoke(cmd, args) {
      if (cmd === 'events_subscribe') {
        const id = args.channel.id;
        let index = 0;
        backend.send = (message) => callbacks.get(id)({ index: index++, message });
      }
      return fakeInvoke(cmd, args);
    },
  };

  const code = readFileSync(join(dist, 'desktop', 'shim', 'chrome.js'), 'utf8');
  vm.runInThisContext(code, {
    filename: join(dist, 'desktop', 'shim', 'chrome.js'),
    importModuleDynamically: vm.constants.USE_MAIN_CONTEXT_DEFAULT_LOADER,
  });
  chrome = globalThis.chrome;
  ({ MSG, ERR } = await import(pathToFileURL(join(dist, 'src', 'shared', 'messages.js')).href));
});

const send = (type, payload = {}) => chrome.runtime.sendMessage({ ...payload, type });
const login = (over = {}) => ({ type: 'login', title: 'Example', username: 'alice', password: 'first-pass', url: 'https://example.com', vault: 'personal', ...over });

test('chrome.* has only the APIs the shim provides', () => {
  assert.deepEqual(Object.keys(chrome).sort(), ['alarms', 'i18n', 'runtime', 'storage', 'tabs']);
  assert.equal(chrome.runtime.id, 'akari-desktop');
  assert.equal(chrome.runtime.getURL(''), `${ORIGIN}/`);
  assert.equal(chrome.runtime.getURL('/src/x.html'), `${ORIGIN}/src/x.html`);
  assert.equal(typeof chrome.i18n.getUILanguage(), 'string');
  for (const missing of ['commands', 'action', 'offscreen', 'windows', 'scripting', 'permissions']) {
    assert.equal(chrome[missing], undefined, missing);
  }
});

test('tabs.query returns no tabs, so the autofill UI stays hidden', async () => {
  assert.deepEqual(await chrome.tabs.query({ active: true, currentWindow: true }), []);
});

test('a fresh vault reports not initialized, then setup unlocks it', async () => {
  assert.deepEqual(await send(MSG.VAULT_STATUS), { ok: true, data: { initialized: false, locked: true } });
  const res = await send(MSG.VAULT_SETUP, { masterPassword: PASSWORD });
  assert.equal(res.ok, true, JSON.stringify(res));
  assert.ok(backend.store.has('akari.vault'), 'record is stored through storage_set');
  assert.ok(backend.store.has('akari.backup'));
  assert.match(backend.session.get('akari.session')?.dek ?? '', /^[A-Za-z0-9+/]{43}=$/, 'data key goes to the Rust session');
  assert.deepEqual((await send(MSG.VAULT_STATUS)).data, { initialized: true, locked: false });
  assert.equal(chrome.runtime.getManifest().version, '0.1.0');
});

test('add, edit and delete an item', async () => {
  const added = await send(MSG.VAULT_SAVE_ITEM, { item: login() });
  assert.equal(added.ok, true, JSON.stringify(added));
  const id = added.data.item.id;
  let all = (await send(MSG.VAULT_GET_ALL)).data;
  assert.equal(all.items.length, 1);
  assert.equal(all.items[0].password, 'first-pass');

  const edited = await send(MSG.VAULT_SAVE_ITEM, { item: { ...all.items[0], title: 'Renamed', password: 'second-pass' } });
  assert.equal(edited.ok, true, JSON.stringify(edited));
  all = (await send(MSG.VAULT_GET_ALL)).data;
  assert.equal(all.items[0].title, 'Renamed');
  assert.equal(all.items[0].password, 'second-pass');

  const deleted = await send(MSG.VAULT_DELETE_ITEM, { id });
  assert.equal(deleted.ok, true, JSON.stringify(deleted));
  all = (await send(MSG.VAULT_GET_ALL)).data;
  assert.equal(all.items.length, 0);
  assert.equal(all.trash.length, 1, 'deleted items go to the trash, as in the extension');
});

test('lock clears the session and tells the popup through storage.onChanged', async () => {
  const seen = [];
  const listener = (changes, area) => seen.push({ area, changes });
  chrome.storage.onChanged.addListener(listener);
  try {
    const res = await send(MSG.VAULT_LOCK);
    assert.equal(res.ok, true);
    assert.equal(backend.session.has('akari.session'), false);
    const removal = seen.find((s) => s.area === 'session' && 'akari.session' in s.changes);
    assert.ok(removal, 'onChanged fired for the session key');
    assert.equal(removal.changes['akari.session'].newValue, undefined);
    assert.deepEqual((await send(MSG.VAULT_STATUS)).data, { initialized: true, locked: true });
  } finally {
    chrome.storage.onChanged.removeListener(listener);
  }
});

test('unlock rejects a wrong password and accepts the right one', async () => {
  const bad = await send(MSG.VAULT_UNLOCK, { masterPassword: 'wrong password' });
  assert.equal(bad.ok, false);
  assert.equal(bad.error.code, ERR.BAD_PASSWORD);
  const good = await send(MSG.VAULT_UNLOCK, { masterPassword: PASSWORD });
  assert.equal(good.ok, true, JSON.stringify(good));
  assert.equal((await send(MSG.VAULT_GET_ALL)).data.trash.length, 1, 'data survived the lock');
});

test('the auto-lock alarm is set in Rust and locks the vault when Rust fires it', async () => {
  assert.ok(backend.alarms.get('akari-autolock') >= 60000, 'auto-lock alarm armed after unlock');
  backend.send({ type: 'alarm', name: 'akari-autolock' });
  for (let i = 0; i < 50 && backend.session.has('akari.session'); i++) await new Promise((r) => setTimeout(r, 10));
  assert.equal(backend.session.has('akari.session'), false);
  assert.equal((await send(MSG.VAULT_STATUS)).data.locked, true);
});

test('a lock request from Rust locks the vault', async () => {
  assert.equal((await send(MSG.VAULT_UNLOCK, { masterPassword: PASSWORD })).ok, true);
  backend.send({ type: 'lock' });
  for (let i = 0; i < 50 && backend.session.has('akari.session'); i++) await new Promise((r) => setTimeout(r, 10));
  assert.equal((await send(MSG.VAULT_STATUS)).data.locked, true);
});

test('"never lock" keeps the key through keep_set, and lock removes it', async () => {
  assert.equal((await send(MSG.VAULT_UNLOCK, { masterPassword: PASSWORD })).ok, true);
  const res = await send(MSG.SETTINGS_SET, { patch: { autoLockMinutes: -1 }, masterPassword: PASSWORD });
  assert.equal(res.ok, true, JSON.stringify(res));
  assert.ok(backend.keep, 'akari.keep went to keep_set, not storage_set');
  assert.equal(backend.store.has('akari.keep'), false);
  assert.equal((await send(MSG.VAULT_LOCK)).ok, true);
  assert.equal(backend.keep, null);
  const back = await send(MSG.SETTINGS_SET, { patch: { autoLockMinutes: 15 } });
  assert.equal(back.ok, true, JSON.stringify(back));
});

test('autofill and passkey messages get a fixed FORBIDDEN error', async () => {
  for (const type of [MSG.AUTOFILL_MATCHES, MSG.AUTOFILL_FILL]) {
    const res = await send(type, { tabId: 1 });
    assert.equal(res.ok, false, type);
    assert.equal(res.error.code, ERR.FORBIDDEN, type);
  }
});

test('a message nobody handles rejects, like an extension with no listener', async () => {
  await assert.rejects(send('nobody/handles-this'), /No handler for nobody\/handles-this/);
});

test('messages and responses are copied, not shared', async () => {
  assert.equal((await send(MSG.VAULT_UNLOCK, { masterPassword: PASSWORD })).ok, true);
  const item = login({ title: 'Copy check' });
  const res = await send(MSG.VAULT_SAVE_ITEM, { item });
  assert.equal(item.id, undefined, 'the sender object is not changed');
  res.data.item.title = 'mutated by the page';
  const all = (await send(MSG.VAULT_GET_ALL)).data;
  assert.ok(all.items.some((i) => i.title === 'Copy check'));
  assert.ok(!all.items.some((i) => i.title === 'mutated by the page'));
});

test('tabs.create opens http(s) links through Rust and never throws', async () => {
  await chrome.tabs.create({ url: 'https://example.com/' });
  assert.equal(backend.opened, 'https://example.com/');
  await chrome.tabs.create({});
});

test('clipboard clearing is scheduled in Rust, with the extension\'s rules for seconds', async () => {
  backend.clipboardClears.length = 0;
  assert.equal((await send(MSG.CLIPBOARD_SCHEDULE_CLEAR, { seconds: 30 })).ok, true);
  assert.equal((await send(MSG.CLIPBOARD_SCHEDULE_CLEAR, { seconds: 0 })).ok, true);
  assert.deepEqual(backend.clipboardClears, [30], '0 seconds means "never" and does not call Rust');
  for (const bad of [-1, 3601, 'x']) {
    const res = await send(MSG.CLIPBOARD_SCHEDULE_CLEAR, { seconds: bad });
    assert.equal(res.ok, false, String(bad));
    assert.equal(res.error.code, ERR.INVALID, String(bad));
  }
  assert.deepEqual(backend.clipboardClears, [30]);
});

test('storage.get(null) is refused instead of reading everything', async () => {
  await assert.rejects(chrome.storage.local.get(null), /not supported/);
});

// Keep this test last: it sends every message type (some change settings or lock).
test('every Akari message type is handled on the desktop, refused on purpose, or excluded', async () => {
  // Handled only inside the extension's offscreen document, never sent by the popup.
  const EXCLUDED = new Set([MSG.OFFSCREEN_CLEAR_CLIPBOARD]);
  const unhandled = [];
  for (const type of Object.values(MSG)) {
    if (EXCLUDED.has(type)) continue;
    try {
      await send(type);
    } catch (e) {
      if (/No handler/.test(e.message)) unhandled.push(type);
      else throw e;
    }
  }
  assert.deepEqual(unhandled, [], 'a new Akari message type needs a desktop handler, a fixed error or an explicit exclusion');
});
