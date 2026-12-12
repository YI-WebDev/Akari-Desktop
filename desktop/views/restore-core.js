// Akari Desktop: the steps of the first-run "start from an Akari backup"
// (docs/ARCHITECTURE.md §10.1). No DOM here, so the unit tests can run it.
//
// 1-2. Read and check the file with Akari's parseBackup (format, version).
// 3-4. Open the record with the master password using Akari's own code
//      (`newer: 'refuse'`), then drop the result at once.
// 5.   Rust stores the record and the attachment boxes unchanged
//      (migrate_adopt: only if there is no vault, deletes nothing).
// 5b.  The backup's settings (Akari U3) are applied; "never lock" is not
//      carried over (it would keep the key on disk): it becomes the default
//      and the page says so.
// 6.   Unlock normally with the same password.

import { openVaultRecord } from '../../src/lib/vault/record.js';
import { parseBackup as parseAkariBackup, MAX_BACKUP_CHARS } from '../../src/lib/vault/backup.js';
import { ERR, MSG, NEVER_LOCK, DEFAULT_SETTINGS } from '../../src/shared/messages.js';

/** Same cap as importing a backup in the extension. */
export { MAX_BACKUP_CHARS };

export class RestoreError extends Error {
  constructor(code, message) {
    super(message);
    this.code = code;
  }
}

const isObject = (v) => v !== null && typeof v === 'object' && !Array.isArray(v);

/**
 * Whether Akari refused data written by a newer version. Akari says so in `details.newer` (api/public-api.json,
 * errorDetails) and, for older callers, `e.newer`. Akari before 1.1 set neither when the vault data itself was
 * newer, only the wording "newer version" (lib/vault/schema.js): kept as the last resort while such a pin is
 * possible (TECHNICAL-DEBT.md D-DESK-3).
 */
export function isNewer(e) {
  return e?.details?.newer === true || e?.newer === true || /newer version/i.test(String(e?.message));
}

/** Checks the text with Akari's `parseBackup`: `{ record, attachments, settings }`. */
export function parseBackup(text) {
  if (typeof text !== 'string' || text.length > MAX_BACKUP_CHARS) throw new RestoreError('TOO_LARGE', 'The file is too large');
  let parsed;
  try {
    parsed = parseAkariBackup(text);
  } catch (e) {
    if (isNewer(e)) throw new RestoreError('NEWER', 'Written by a newer version of Akari');
    throw new RestoreError('NOT_BACKUP', 'Not an Akari backup file');
  }
  if (!isObject(parsed.record)) throw new RestoreError('NOT_BACKUP', 'Not an Akari backup file');
  return { record: parsed.record, attachments: parsed.attachments, settings: parsed.settings };
}

/** The settings to apply from a backup (already cleaned by Akari), or null. */
export function settingsToApply(settings) {
  if (!isObject(settings)) return { patch: null, lockReset: false };
  const lockReset = settings.autoLockMinutes === NEVER_LOCK;
  const patch = { ...settings, ...(lockReset && { autoLockMinutes: DEFAULT_SETTINGS.autoLockMinutes }) };
  return { patch, lockReset };
}

/** Opens the record to prove the password and the version; keeps nothing. */
export async function checkPassword(record, password) {
  try {
    await openVaultRecord(record, password);
  } catch (e) {
    if (e?.code === ERR.BAD_PASSWORD) throw new RestoreError('BAD_PASSWORD', 'Wrong master password');
    if (isNewer(e)) throw new RestoreError('NEWER', 'Written by a newer version of Akari');
    throw new RestoreError('NOT_BACKUP', 'The vault in this file cannot be read');
  }
}

/**
 * Runs steps 1-6. `deps.adopt(record, attachments)` is migrate_adopt;
 * `deps.send(message)` is chrome.runtime.sendMessage. `onStep(name)` reports
 * progress: 'check', 'save', 'unlock'.
 */
export async function restore({ text, password }, { adopt, send, onStep = () => {} }) {
  onStep('check');
  const { record, attachments, settings } = parseBackup(text);
  await checkPassword(record, password);
  onStep('save');
  let skipped;
  try {
    ({ skipped } = await adopt(record, attachments));
  } catch (e) {
    if (e?.code === 'CONFLICT') throw new RestoreError('CONFLICT', 'A vault already exists');
    throw new RestoreError('SAVE_FAILED', String(e?.code || 'ERROR'));
  }
  // The vault is stored; failing to apply the settings only leaves the defaults.
  const { patch, lockReset } = settingsToApply(settings);
  let settingsApplied = null;
  if (patch) {
    try {
      settingsApplied = (await send({ type: MSG.SETTINGS_SET, patch }))?.ok === true;
    } catch {
      settingsApplied = false;
    }
  }
  onStep('unlock');
  const res = await send({ type: MSG.VAULT_UNLOCK, masterPassword: password });
  return { skipped: Number(skipped) || 0, unlocked: res?.ok === true, settingsApplied, lockReset: lockReset && settingsApplied === true };
}
