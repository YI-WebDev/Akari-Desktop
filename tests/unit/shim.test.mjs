// Runs the built shim (dist/desktop/shim) and the real Akari vault-service in
// Node, with a fake Tauri IPC that behaves like the Rust commands.
// Covers, at the service level: create, lock, unlock, add, edit and delete
// items, attachments, the desktop platform object and the first-run restore.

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
  store: new Map(), // key -> { rev, value }
  keep: null,
  session: new Map(),
  alarms: new Map(),
  calls: [],
  clipboardClears: [],
  copies: [],
  saves: [],
  saveAnswer: true,
  desktop: { version: 1, lockOnSessionLock: true, lockOnSuspend: true, appFill: true, shortcut: null },
  send: null,
};
const copy = (v) => (v === undefined ? undefined : JSON.parse(JSON.stringify(v)));
const fail = (code, message) => Object.assign(new Error(message), { code });

// The same rules as the Rust commands (crates/akari-store, src-tauri/src/commands.rs,
// session.rs): key allowlist, value shapes, size limits, revisions (phase 1 finding C-4).
const KIB = 1024;
const MIB = 1024 * KIB;
const ATT_RE = /^akari\.att\.[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/;
const MAX_BYTES = { vault: 64 * MIB, settings: 64 * KIB, backup: 64 * KIB, att: 7 * MIB };
const isObject = (v) => v !== null && typeof v === 'object' && !Array.isArray(v);
const byteSize = (v) => Buffer.byteLength(JSON.stringify(v));

function kindOf(key) {
  if (key === 'akari.vault') return 'vault';
  if (key === 'akari.settings') return 'settings';
  if (key === 'akari.backup') return 'backup';
  if (typeof key === 'string' && ATT_RE.test(key)) return 'att';
  throw fail('INVALID', 'key is not allowed');
}

function checkValue(kind, value) {
  if (!isObject(value)) throw fail('INVALID', 'invalid value: not an object');
  if (kind === 'att') {
    const keys = Object.keys(value);
    const ok = keys.length === 3 && typeof value.v === 'number' && typeof value.iv === 'string' && typeof value.ct === 'string';
    if (!ok) throw fail('INVALID', 'invalid value: attachment box must be { v, iv, ct }');
  }
  const size = byteSize(value);
  if (size > MAX_BYTES[kind]) throw fail('QUOTA', 'value is too large');
  return size;
}

const isDek = (b64) => typeof b64 === 'string' && /^[A-Za-z0-9+/]*={0,2}$/.test(b64) && Buffer.from(b64, 'base64').length === 32;

function setValue(key, value, expectedRev) {
  const kind = kindOf(key);
  checkValue(kind, value);
  const current = backend.store.get(key)?.rev ?? 0;
  if (expectedRev != null && expectedRev !== current) throw fail('CONFLICT', `revision mismatch (current ${current})`);
  backend.store.set(key, { rev: current + 1, value: copy(value) });
  return current + 1;
}

function migrateAdopt({ record, attachments }) {
  const recordOk = isObject(record) && Number.isInteger(record.version) && isObject(record.kdf)
    && isObject(record.wrappedKey) && isObject(record.data);
  if (!recordOk) throw fail('INVALID', 'invalid value: record must be { version, kdf, wrappedKey, data }');
  checkValue('vault', record);
  if (!isObject(attachments)) throw fail('INVALID', 'attachments');
  if (backend.store.has('akari.vault')) throw fail('CONFLICT', 'revision mismatch');
  let skipped = 0;
  const valid = [];
  for (const [id, box] of Object.entries(attachments)) {
    const key = `akari.att.${id}`;
    try {
      checkValue(kindOf(key), box);
      valid.push([key, box]);
    } catch {
      skipped++;
    }
  }
  const toWrite = [];
  for (const [key, box] of valid) {
    const existing = backend.store.get(key);
    if (!existing) toWrite.push([key, box]);
    else if (JSON.stringify(existing.value) !== JSON.stringify(box)) throw fail('CONFLICT', 'revision mismatch');
  }
  for (const [key, box] of toWrite) setValue(key, box, 0);
  setValue('akari.vault', record, 0);
  return { skipped };
}

function fakeInvoke(cmd, args = {}, options = {}) {
  backend.calls.push(cmd);
  if (cmd === 'save_file') {
    if (!(args instanceof Uint8Array)) throw fail('INVALID', 'file contents must be bytes');
    // validate_file_name in commands.rs.
    const name = decodeURIComponent(options?.headers?.['x-akari-file-name'] ?? '');
    const chars = Array.from(name).length;
    if (!chars || chars > 255 || !name.replace(/^[. ]+|[. ]+$/g, '') || /[\\/:*?"<>|\u0000-\u001f\u007f-\u009f]/.test(name)) {
      throw fail('INVALID', 'invalid file name');
    }
    if (args.length > 64 * MIB) throw fail('QUOTA', 'file is too large');
    backend.saves.push({ name, bytes: Buffer.from(args) });
    return { saved: backend.saveAnswer };
  }
  args = copy(args);
  switch (cmd) {
    case 'plugin:app|version': return '0.1.0';
    case 'storage_get': {
      if (!Array.isArray(args.keys)) throw fail('INVALID', 'keys');
      args.keys.forEach(kindOf);
      const out = {};
      let total = 0;
      for (const k of args.keys) {
        const e = backend.store.get(k);
        if (!e || k in out) continue;
        total += byteSize(e.value);
        if (total > 64 * MIB) throw fail('QUOTA', 'response is too large');
        out[k] = copy(e.value);
      }
      return out;
    }
    case 'storage_get_keys': return [...backend.store.keys()].sort();
    case 'storage_set': return { rev: setValue(args.key, args.value, args.expectedRev) };
    case 'storage_remove':
      if (!Array.isArray(args.keys)) throw fail('INVALID', 'keys');
      args.keys.forEach(kindOf);
      for (const k of args.keys) backend.store.delete(k);
      return null;
    case 'keep_get': return backend.keep ? { dek: backend.keep } : null;
    case 'keep_set':
      if (!isDek(args.dek)) throw fail('INVALID', 'session value has the wrong shape');
      backend.keep = args.dek;
      return null;
    case 'keep_remove': backend.keep = null; return null;
    case 'session_get':
      if (args.key !== 'akari.session' && args.key !== 'akari.swept') throw fail('INVALID', 'session key is not allowed');
      return backend.session.has(args.key) ? copy(backend.session.get(args.key)) : null;
    case 'session_set': {
      const v = args.value;
      if (args.key === 'akari.session') {
        if (!isObject(v) || Object.keys(v).length !== 1 || !isDek(v.dek)) throw fail('INVALID', 'session value has the wrong shape');
      } else if (args.key === 'akari.swept') {
        if (v !== true) throw fail('INVALID', 'session value has the wrong shape');
      } else {
        throw fail('INVALID', 'session key is not allowed');
      }
      backend.session.set(args.key, v);
      return null;
    }
    case 'session_remove':
      if (args.key !== 'akari.session' && args.key !== 'akari.swept') throw fail('INVALID', 'session key is not allowed');
      backend.session.delete(args.key);
      return null;
    case 'alarm_create':
      if (args.name !== 'akari-autolock' || !(args.delayMs >= 1000 && args.delayMs <= 86400000)) throw fail('INVALID', 'alarm');
      backend.alarms.set(args.name, args.delayMs);
      return null;
    case 'alarm_clear':
      if (args.name !== 'akari-autolock') throw fail('INVALID', 'unknown alarm');
      return backend.alarms.delete(args.name);
    case 'open_external': backend.opened = args.url; return null;
    case 'clipboard_schedule_clear':
      if (!(args.seconds >= 0 && args.seconds <= 3600)) throw fail('INVALID', 'Invalid seconds');
      backend.clipboardClears.push(args.seconds);
      return null;
    case 'clipboard_copy':
      if (typeof args.text !== 'string' || Buffer.byteLength(args.text) > 64 * KIB) throw fail('QUOTA', 'text is too large');
      if (typeof args.secret !== 'boolean' || !(args.clearSeconds >= 0 && args.clearSeconds <= 3600)) throw fail('INVALID', 'args');
      backend.copies.push(args);
      return null;
    case 'migrate_adopt': return migrateAdopt(args);
    case 'desktop_settings_get': return { ...backend.desktop, shortcutError: null };
    case 'desktop_settings_set': {
      // DesktopSettings::apply_patch in crates/akari-store/src/desktop.rs.
      if (!isObject(args.patch)) throw fail('INVALID', 'patch');
      const next = { ...backend.desktop };
      for (const [k, v] of Object.entries(args.patch)) {
        if (k === 'version' && v === 1) continue;
        if (['lockOnSessionLock', 'lockOnSuspend', 'appFill'].includes(k) && typeof v === 'boolean') next[k] = v;
        else if (k === 'shortcut' && (v === null || (typeof v === 'string' && /^(Ctrl\+)?(Shift\+)?(Alt\+)?([A-Z0-9]|F([1-9]|1[0-13-9]|2[0-4]))$/.test(v) && /Ctrl|Alt/.test(v)
          && !/^Ctrl\+(Shift\+)?Alt\+[A-Z0-9]$/.test(v) && v !== 'Ctrl+Shift+L' && v !== 'Alt+F4'))) next[k] = v;
        else throw fail('INVALID', 'invalid value: unknown or invalid setting');
      }
      backend.desktop = next;
      return { ...next, shortcutError: null };
    }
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
    async invoke(cmd, args, options) {
      if (cmd === 'events_subscribe') {
        const id = args.channel.id;
        let index = 0;
        backend.send = (message) => callbacks.get(id)({ index: index++, message });
      }
      return fakeInvoke(cmd, args, options);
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

test('the fake Tauri refuses what Rust refuses', async () => {
  await assert.rejects(chrome.storage.local.set({ 'akari.att.0123ABCD-4567-89ab-cdef-0123456789ab': { v: 1, iv: 'a', ct: 'b' } }), /not allowed/);
  await assert.rejects(chrome.storage.local.set({ 'akari.att.0123abcd-4567-89ab-cdef-0123456789ab': { v: 1, iv: 'a' } }), /attachment box/);
  await assert.rejects(chrome.storage.local.set({ 'akari.settings': { big: 'x'.repeat(64 * 1024) } }), /too large/);
  await assert.rejects(chrome.storage.local.get(['akari.session']), /not allowed/);
  await assert.rejects(chrome.storage.local.set({ 'akari.keep': { dek: 'AAEC' } }), /wrong shape/);
  await assert.rejects(chrome.storage.session.set({ 'akari.session': { dek: 'AAEC' } }), /wrong shape/);
});

test('attachments are stored as { v, iv, ct } boxes and read back', async () => {
  assert.equal((await send(MSG.VAULT_UNLOCK, { masterPassword: PASSWORD })).ok, true);
  const saved = await send(MSG.VAULT_SAVE_ITEM, { item: login({ title: 'With a file' }) });
  assert.equal(saved.ok, true, JSON.stringify(saved));
  const itemId = saved.data.item.id;
  const bytes = Buffer.from('attachment bytes \u0000\u0001ÿ');
  const added = await send(MSG.VAULT_ADD_ATTACHMENT, { itemId, name: 'note.bin', mime: 'application/octet-stream', data: bytes.toString('base64') });
  assert.equal(added.ok, true, JSON.stringify(added));
  const attKeys = [...backend.store.keys()].filter((k) => k.startsWith('akari.att.'));
  assert.equal(attKeys.length, 1);
  assert.deepEqual(Object.keys(backend.store.get(attKeys[0]).value).sort(), ['ct', 'iv', 'v']);
  const item = (await send(MSG.VAULT_GET_ALL)).data.items.find((i) => i.id === itemId);
  const got = await send(MSG.VAULT_GET_ATTACHMENT, { itemId, attachmentId: item.attachments[0].id });
  assert.equal(got.ok, true, JSON.stringify(got));
  assert.equal(got.data.data, bytes.toString('base64'));
});

test('the desktop platform object: copy and saveFile go to Rust', async () => {
  const p = globalThis.__akariPlatform;
  assert.equal(p.kind, 'desktop');
  assert.ok(Object.isFrozen(p) && Object.isFrozen(p.can));
  assert.deepEqual({ ...p.can }, { autofill: false, passkeyPage: false, appFill: false, captureQr: false, startFromBackup: true });
  assert.deepEqual([p.settingsPage.name, p.settingsPage.desc], ['デスクトップ', 'ほかのアプリへの入力・ロック・ショートカット']);
  assert.equal(typeof p.settingsPage.open, 'function');
  assert.equal(p.lockNote(), null);
  const setNote = globalThis.__akariDesktopShim.setLockNote;
  setNote('「Slack」に入力するには、\nロックを解除してください\u0007');
  assert.equal(p.lockNote(), '「Slack」に入力するには、 ロックを解除してください');
  setNote('x'.repeat(500));
  assert.equal(p.lockNote().length, 200);
  for (const v of ['   ', null, 42]) {
    setNote(v);
    assert.equal(p.lockNote(), null, String(v));
  }

  backend.copies.length = 0;
  await p.copy('secret value', { secret: true });
  await p.copy('alice');
  assert.deepEqual(backend.copies, [
    { text: 'secret value', secret: true, clearSeconds: 0 },
    { text: 'alice', secret: false, clearSeconds: 0 },
  ]);

  backend.saves.length = 0;
  backend.saveAnswer = true;
  assert.equal(await p.saveFile('akari-backup 写.json', new Blob(['{"a":1}'], { type: 'application/json' })), true);
  assert.deepEqual(backend.saves.map((s) => [s.name, s.bytes.toString()]), [['akari-backup 写.json', '{"a":1}']]);
  backend.saveAnswer = false;
  assert.equal(await p.saveFile('x.csv', new Blob(['a'])), false, 'cancelled in the dialog');
  backend.saveAnswer = true;
  backend.saves.length = 0;
  const long = 'x'.repeat(300) + '.txt';
  for (const name of ['a/b.json', 'memo: 2026?.txt', 'a\\b|c*"d<e>.txt', 'tab\there\u0085.txt', 'end dots. . .', '...', '', long, 'lone \ud800 surrogate.txt']) {
    assert.equal(await p.saveFile(name, new Blob(['a'])), true, `${name} is saved under a name Rust accepts`);
  }
  assert.deepEqual(backend.saves.map((s) => s.name), [
    'a_b.json', 'memo_ 2026_.txt', 'a_b_c__d_e_.txt', 'tab_here_.txt', 'end dots', 'download', 'download', 'x'.repeat(255),
    'lone � surrogate.txt',
  ]);
});

test('desktop settings: read the defaults, patch, and reject a whole bad patch', async () => {
  const ipc = await import(pathToFileURL(join(dist, 'desktop', 'shim', 'ipc.js')).href);
  assert.deepEqual(await ipc.desktopSettingsGet(), {
    version: 1, lockOnSessionLock: true, lockOnSuspend: true, appFill: true, shortcut: null, shortcutError: null,
  });
  const next = await ipc.desktopSettingsSet({ lockOnSuspend: false, shortcut: 'Ctrl+Shift+F9' });
  assert.equal(next.lockOnSuspend, false);
  assert.equal(next.shortcut, 'Ctrl+Shift+F9');
  for (const bad of [{ appFill: false, unknown: 1 }, { shortcut: 'Ctrl+Shift+L' }, { shortcut: 'Ctrl+Alt+A' }, { appFill: 'no' }]) {
    await assert.rejects(ipc.desktopSettingsSet(bad), (e) => e.code === 'INVALID', JSON.stringify(bad));
  }
  assert.deepEqual(await ipc.desktopSettingsGet(), { ...next }, 'nothing changed by the rejected patches');
});

test('restore: a backup whose data was written by a newer Akari asks to update the app', async () => {
  const { restore, RestoreError } = await import(pathToFileURL(join(dist, 'desktop', 'views', 'restore-core.js')).href);
  const { createVaultRecord } = await import(pathToFileURL(join(dist, 'src', 'lib', 'vault', 'record.js')).href);
  const { DATA_SCHEMA } = await import(pathToFileURL(join(dist, 'src', 'lib', 'vault', 'schema.js')).href);
  const { exportBackup } = await import(pathToFileURL(join(dist, 'src', 'lib', 'vault', 'backup.js')).href);
  const record = await createVaultRecord('newer password', { schema: DATA_SCHEMA + 1, vaults: [], items: [], trash: [] }, { iterations: 1000 });
  const adopted = [];
  const deps = { adopt: async (...a) => { adopted.push(a); return { skipped: 0 }; }, send: async () => ({ ok: true }) };
  await assert.rejects(
    restore({ text: exportBackup(record), password: 'newer password' }, deps),
    (e) => e instanceof RestoreError && e.code === 'NEWER',
  );
  assert.equal(adopted.length, 0, 'nothing is stored');
});

test('first-run restore: the backup is stored unchanged and opens with the same password', async () => {
  const { restore, RestoreError } = await import(pathToFileURL(join(dist, 'desktop', 'views', 'restore-core.js')).href);
  const ipc = await import(pathToFileURL(join(dist, 'desktop', 'shim', 'ipc.js')).href);
  const deps = { adopt: ipc.migrateAdopt, send: (m) => chrome.runtime.sendMessage(m) };

  assert.equal((await send(MSG.VAULT_UNLOCK, { masterPassword: PASSWORD })).ok, true);
  const before = (await send(MSG.VAULT_GET_ALL)).data;
  const withFile = before.items.find((i) => i.attachments?.length);
  assert.ok(withFile, 'the vault has an attachment to carry over');
  const attBefore = (await send(MSG.VAULT_GET_ATTACHMENT, { itemId: withFile.id, attachmentId: withFile.attachments[0].id })).data.data;
  const { json } = (await send(MSG.VAULT_EXPORT)).data;
  const recordBefore = backend.store.get('akari.vault').value;

  // A new PC: nothing stored yet.
  assert.equal((await send(MSG.VAULT_LOCK)).ok, true);
  const snapshot = new Map(backend.store);
  backend.store.clear();
  backend.keep = null;
  assert.equal((await send(MSG.VAULT_STATUS)).data.initialized, false);

  // Wrong password, not a backup, an unknown backup format version: nothing is written.
  await assert.rejects(restore({ text: json, password: 'wrong password' }, deps), (e) => e instanceof RestoreError && e.code === 'BAD_PASSWORD');
  await assert.rejects(restore({ text: '{"format":"other"}', password: PASSWORD }, deps), (e) => e.code === 'NOT_BACKUP');
  await assert.rejects(restore({ text: 'not json', password: PASSWORD }, deps), (e) => e.code === 'NOT_BACKUP');
  const obj = JSON.parse(json);
  await assert.rejects(restore({ text: JSON.stringify({ ...obj, version: 99 }), password: PASSWORD }, deps), (e) => e.code === 'NEWER');
  await assert.rejects(restore({ text: JSON.stringify({ ...obj, version: 0 }), password: PASSWORD }, deps), (e) => e.code === 'NOT_BACKUP');
  await assert.rejects(restore({ text: JSON.stringify({ ...obj, vault: 'x' }), password: PASSWORD }, deps), (e) => e.code === 'NOT_BACKUP');
  assert.equal(backend.store.size, 0);

  const steps = [];
  const res = await restore({ text: json, password: PASSWORD }, { ...deps, onStep: (s) => steps.push(s) });
  assert.deepEqual(res, { skipped: 0, unlocked: true, settingsApplied: true, lockReset: false });
  assert.deepEqual(steps, ['check', 'save', 'unlock']);
  assert.deepEqual(backend.store.get('akari.vault').value, recordBefore, 'record stored unchanged (not re-encrypted)');
  const after = (await send(MSG.VAULT_GET_ALL)).data;
  assert.deepEqual(after.items.map((i) => i.id).sort(), before.items.map((i) => i.id).sort());
  assert.deepEqual(after.trash.map((i) => i.id).sort(), before.trash.map((i) => i.id).sort(), 'the trash comes along');
  const attAfter = (await send(MSG.VAULT_GET_ATTACHMENT, { itemId: withFile.id, attachmentId: withFile.attachments[0].id })).data.data;
  assert.equal(attAfter, attBefore, 'attachment bytes are identical');

  // The same backup again: CONFLICT, and nothing changes.
  const stored = JSON.stringify([...backend.store]);
  await assert.rejects(restore({ text: json, password: PASSWORD }, deps), (e) => e.code === 'CONFLICT');
  assert.equal(JSON.stringify([...backend.store]), stored);

  // Back to the vault the other tests use.
  backend.store = snapshot;
  assert.equal((await send(MSG.VAULT_UNLOCK, { masterPassword: PASSWORD })).ok, true);
});

test('restore carries over the trash attachments, settings and app links of a new backup; never-lock becomes 15 minutes', async () => {
  const { restore } = await import(pathToFileURL(join(dist, 'desktop', 'views', 'restore-core.js')).href);
  const ipc = await import(pathToFileURL(join(dist, 'desktop', 'shim', 'ipc.js')).href);
  const deps = { adopt: ipc.migrateAdopt, send: (m) => chrome.runtime.sendMessage(m) };
  assert.equal((await send(MSG.VAULT_UNLOCK, { masterPassword: PASSWORD })).ok, true);
  const snapshot = new Map(backend.store);
  const keepBefore = backend.keep;

  const { item } = (await send(MSG.VAULT_SAVE_ITEM, { item: login({ title: 'Linked' }) })).data;
  assert.equal((await send(MSG.VAULT_LINK_APP, { itemId: item.id, app: { exe: 'Slack.exe', signer: 'Slack Technologies, LLC' } })).ok, true);
  const { item: gone } = (await send(MSG.VAULT_SAVE_ITEM, { item: login({ title: 'Trashed' }) })).data;
  const att = (await send(MSG.VAULT_ADD_ATTACHMENT, { itemId: gone.id, name: 't.txt', mime: 'text/plain', data: Buffer.from('in the trash').toString('base64') })).data.item.attachments[0];
  assert.equal((await send(MSG.VAULT_DELETE_ITEM, { id: gone.id })).ok, true);
  assert.equal((await send(MSG.SETTINGS_SET, { patch: { autoLockMinutes: -1, theme: 'light', clipboardClearSeconds: 10 }, masterPassword: PASSWORD })).ok, true);
  const { json } = (await send(MSG.VAULT_EXPORT)).data;
  const backup = JSON.parse(json);
  assert.equal(backup.version, 2, 'a linked login makes it version 2');
  assert.ok(backup.attachments[att.id], 'the trashed attachment box is in the backup');
  assert.equal(backup.settings.autoLockMinutes, -1);

  assert.equal((await send(MSG.VAULT_LOCK)).ok, true);
  backend.store.clear();
  backend.keep = null;
  const res = await restore({ text: json, password: PASSWORD }, deps);
  assert.deepEqual(res, { skipped: 0, unlocked: true, settingsApplied: true, lockReset: true });
  const settings = (await send(MSG.SETTINGS_GET)).data;
  assert.deepEqual({ ...settings }, { ...backup.settings, autoLockMinutes: 15 });
  assert.equal(backend.keep, null, 'no key on disk');
  const after = (await send(MSG.VAULT_GET_ALL)).data;
  assert.deepEqual(after.items.find((i) => i.id === item.id).apps, [{ exe: 'slack.exe', signer: 'Slack Technologies, LLC', title: null }]);
  assert.ok(backend.store.has(`akari.att.${att.id}`), 'the trashed attachment box is stored');
  const restored = (await send(MSG.VAULT_RESTORE_ITEMS, { ids: [gone.id] }));
  assert.equal(restored.ok, true);
  assert.equal((await send(MSG.VAULT_GET_ATTACHMENT, { itemId: gone.id, attachmentId: att.id })).data.data, Buffer.from('in the trash').toString('base64'));

  // An old backup without settings: the defaults stay, nothing to report.
  const old = { ...backup, version: 1 };
  delete old.settings;
  assert.equal((await send(MSG.VAULT_LOCK)).ok, true);
  backend.store.clear();
  backend.keep = null;
  const plain = await restore({ text: JSON.stringify(old), password: PASSWORD }, deps);
  assert.deepEqual(plain, { skipped: 0, unlocked: true, settingsApplied: null, lockReset: false });

  backend.store = snapshot;
  backend.keep = keepBefore;
  assert.equal((await send(MSG.VAULT_UNLOCK, { masterPassword: PASSWORD })).ok, true);
});

test('restore stops before writing when an attachment with the same id differs', async () => {
  const { restore } = await import(pathToFileURL(join(dist, 'desktop', 'views', 'restore-core.js')).href);
  const ipc = await import(pathToFileURL(join(dist, 'desktop', 'shim', 'ipc.js')).href);
  const { json } = (await send(MSG.VAULT_EXPORT)).data;
  const [attId] = Object.keys(JSON.parse(json).attachments);
  assert.equal((await send(MSG.VAULT_LOCK)).ok, true);
  const snapshot = new Map(backend.store);
  backend.store = new Map([[`akari.att.${attId}`, { rev: 1, value: { v: 1, iv: 'b3RoZXI=', ct: 'b3RoZXI=' } }]]);
  await assert.rejects(
    restore({ text: json, password: PASSWORD }, { adopt: ipc.migrateAdopt, send: (m) => chrome.runtime.sendMessage(m) }),
    (e) => e.code === 'CONFLICT',
  );
  assert.deepEqual([...backend.store.keys()], [`akari.att.${attId}`], 'no record and no other attachment written');
  assert.deepEqual(backend.store.get(`akari.att.${attId}`).value, { v: 1, iv: 'b3RoZXI=', ct: 'b3RoZXI=' }, 'existing file unchanged');
  backend.store = snapshot;
  assert.equal((await send(MSG.VAULT_UNLOCK, { masterPassword: PASSWORD })).ok, true);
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
