// Akari Desktop: thin wrappers around the Rust commands (docs/ARCHITECTURE.md §5.2).
// Every command checks its input again on the Rust side; nothing here is trusted.

import { Channel, invoke } from '../../vendor/tauri-api/core.js';
import { getVersion } from '../../vendor/tauri-api/app.js';

function toError(e) {
  const err = new Error(typeof e?.message === 'string' ? e.message : String(e));
  err.code = typeof e?.code === 'string' ? e.code : 'INTERNAL';
  return err;
}

async function call(cmd, args) {
  try {
    return await invoke(cmd, args);
  } catch (e) {
    throw toError(e);
  }
}

export const storageGet = (keys) => call('storage_get', { keys });
export const storageGetKeys = () => call('storage_get_keys');
export const storageSet = (key, value) => call('storage_set', { key, value });
export const storageRemove = (keys) => call('storage_remove', { keys });

// akari.keep (the "never lock" key) has its own commands (ARCHITECTURE.md §6.7).
export const keepGet = () => call('keep_get');
export const keepSet = (value) => call('keep_set', { dek: value?.dek });
export const keepRemove = () => call('keep_remove');

export const sessionGet = (key) => call('session_get', { key });
export const sessionSet = (key, value) => call('session_set', { key, value });
export const sessionRemove = (key) => call('session_remove', { key });

export const alarmCreate = (name, delayMs) => call('alarm_create', { name, delayMs });
export const alarmClear = (name) => call('alarm_clear', { name });

export const clipboardScheduleClear = (seconds) => call('clipboard_schedule_clear', { seconds });

export const openExternal = (url) => call('open_external', { url });

/** Receives `{ type: 'alarm', name }` and `{ type: 'lock' }` from Rust. */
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
