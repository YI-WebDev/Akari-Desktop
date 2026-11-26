// Akari Desktop: the steps of the first-run "start from an Akari backup"
// (docs/ARCHITECTURE.md §10.1). No DOM here, so the unit tests can run it.
//
// 1-2. Read and check the file like Akari's importBackup does.
// 3-4. Open the record with the master password using Akari's own code
//      (`newer: 'refuse'`), then drop the result at once.
// 5.   Rust stores the record and the attachment boxes unchanged
//      (migrate_adopt: only if there is no vault, deletes nothing).
// 6.   Unlock normally with the same password.

import { openVaultRecord } from '../../src/lib/vault/record.js';
import { BACKUP_FORMAT, BACKUP_VERSION } from '../../src/lib/vault/backup.js';
import { ERR, MSG } from '../../src/shared/messages.js';

/** Same cap as importing a backup in the extension (vault-service.js). */
export const MAX_BACKUP_CHARS = 60 * 1024 * 1024;

export class RestoreError extends Error {
  constructor(code, message) {
    super(message);
    this.code = code;
  }
}

const isObject = (v) => v !== null && typeof v === 'object' && !Array.isArray(v);

/** Checks the text like `importBackup` (lib/vault/backup.js). */
export function parseBackup(text) {
  if (typeof text !== 'string' || text.length > MAX_BACKUP_CHARS) throw new RestoreError('TOO_LARGE', 'The file is too large');
  let obj;
  try {
    obj = JSON.parse(text);
  } catch {
    throw new RestoreError('NOT_BACKUP', 'Not an Akari backup file');
  }
  if (!isObject(obj) || obj.format !== BACKUP_FORMAT || obj.version !== BACKUP_VERSION
    || (obj.attachments !== undefined && !isObject(obj.attachments)) || !isObject(obj.vault)) {
    throw new RestoreError('NOT_BACKUP', 'Not an Akari backup file');
  }
  return { record: obj.vault, attachments: obj.attachments ?? {} };
}

/** Opens the record to prove the password and the version; keeps nothing. */
export async function checkPassword(record, password) {
  try {
    await openVaultRecord(record, password);
  } catch (e) {
    if (e?.code === ERR.BAD_PASSWORD) throw new RestoreError('BAD_PASSWORD', 'Wrong master password');
    // Akari has no error code for this case yet; its message is the only
    // signal (lib/vault/schema.js migrateData). tests/unit/shim.test.mjs
    // fails if the wording changes.
    if (/newer version/i.test(String(e?.message))) throw new RestoreError('NEWER', 'Written by a newer version of Akari');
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
  const { record, attachments } = parseBackup(text);
  await checkPassword(record, password);
  onStep('save');
  let skipped;
  try {
    ({ skipped } = await adopt(record, attachments));
  } catch (e) {
    if (e?.code === 'CONFLICT') throw new RestoreError('CONFLICT', 'A vault already exists');
    throw new RestoreError('SAVE_FAILED', String(e?.code || 'ERROR'));
  }
  onStep('unlock');
  const res = await send({ type: MSG.VAULT_UNLOCK, masterPassword: password });
  return { skipped: Number(skipped) || 0, unlocked: res?.ok === true };
}
