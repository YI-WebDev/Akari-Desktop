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

test('every chrome.alarms name Akari creates in the services the desktop loads is allowed in Rust', () => {
  const vs = readFileSync(join(akariSrc, 'background', 'vault-service.js'), 'utf8');
  const created = [...vs.matchAll(/alarms\.create\((\w+)/g)].map((m) => m[1]);
  assert.deepEqual([...new Set(created)], ['AUTOLOCK_ALARM'], 'vault-service creates a new alarm: allow it in src-tauri/src/alarms.rs');
});
