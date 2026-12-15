// Akari Desktop: thin wrappers around the Rust commands (docs/ARCHITECTURE.md §5.2).
// Every command checks its input again on the Rust side; nothing here is trusted.

import { Channel, invoke } from '../../vendor/tauri-api/core.js';
import { getVersion } from '../../vendor/tauri-api/app.js';

function toError(e) {
  const err = new Error(typeof e?.message === 'string' ? e.message : String(e));
  err.code = typeof e?.code === 'string' ? e.code : 'INTERNAL';
  return err;
}

async function call(cmd, args, options) {
  try {
    return await invoke(cmd, args, options);
  } catch (e) {
    throw toError(e);
  }
}

export const storageGet = (keys) => call('storage_get', { keys });
export const storageGetKeys = () => call('storage_get_keys');
export const storageSet = (key, value) => call('storage_set', { key, value });
export const storageRemove = (keys) => call('storage_remove', { keys });

// akari.keep (the "never lock" key) has its own commands and lives in keep.bin,
// wrapped with DPAPI (ARCHITECTURE.md §6.7).
export const keepGet = () => call('keep_get');
export const keepSet = (value) => call('keep_set', { dek: value?.dek });
export const keepRemove = () => call('keep_remove');

export const sessionGet = (key) => call('session_get', { key });
export const sessionSet = (key, value) => call('session_set', { key, value });
export const sessionRemove = (key) => call('session_remove', { key });

export const alarmCreate = (name, delayMs) => call('alarm_create', { name, delayMs });
export const alarmClear = (name) => call('alarm_clear', { name });

export const clipboardScheduleClear = (seconds) => call('clipboard_schedule_clear', { seconds });
export const clipboardCopy = (text, secret, clearSeconds = 0) => call('clipboard_copy', { text, secret, clearSeconds });

/**
 * Shows the native save dialog for `bytes` (a Uint8Array) with a suggested
 * name. Resolves `{ saved }`. The bytes go as the raw IPC body; the page never
 * chooses the path (ARCHITECTURE.md §5.2).
 */
export const saveFile = (name, bytes) =>
  call('save_file', bytes, { headers: { 'x-akari-file-name': encodeURIComponent(name) } });

/** Desktop-only settings in desktop.json (ARCHITECTURE.md §6.8). */
export const desktopSettingsGet = () => call('desktop_settings_get');
export const desktopSettingsSet = (patch) => call('desktop_settings_set', { patch });

/**
 * Start at sign-in (ARCHITECTURE.md §8.6). The state is this user's `Run`
 * value in the registry, nothing else. Both resolve
 * `{ enabled, disabledByWindows }`.
 */
export const autostartGet = () => call('autostart_get');
export const autostartSet = (enabled) => call('autostart_set', { enabled });

/** First-run migration: stores a backup's record and attachment boxes unchanged (§10.1). */
export const migrateAdopt = (record, attachments) => call('migrate_adopt', { record, attachments });

export const openExternal = (url) => call('open_external', { url });

/** Answers a request Rust made for filling another app (appfill-service.js). */
export const appfillReply = (reqId, ok, data, error) => call('appfill_reply', { reqId, ok, data, error });

/**
 * Receives events from Rust: `{ type: 'alarm', name }`, `{ type: 'lock' }`,
 * `{ type: 'appfill', reqId, request, ... }`, `{ type: 'lockNote', text }` and `{ type: 'keepWarning', text }`.
 * @returns {Promise<{lockNote: string | null, keepWarning: string | null}>} Both notes for the first lock screen.
 */
export function subscribe(onEvent) {
  const channel = new Channel();
  channel.onmessage = onEvent;
  return call('events_subscribe', { channel });
}

export async function appVersion() {
  try {
    return await getVersion();
  } catch (e) {
    throw toError(e);
  }
}
