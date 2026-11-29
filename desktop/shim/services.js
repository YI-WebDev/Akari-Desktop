// Akari Desktop: loads the background services that run on the desktop and
// starts the router. Loaded by chrome.js through import() after IPC is ready.
//
// Loaded: router, vault-service (and what it imports), the desktop clipboard
// service, and the answers for filling another app (appfill-service.js,
// which is not on the router). Not loaded: sw.js, autofill-service, passkey-service, clipboard.js,
// badge.js. They register handlers or touch chrome.* APIs that do not exist
// here as soon as they are imported (docs/UI-SHARING.md §3.7).

import { register, installRouter } from '../../src/background/router.js';
import '../../src/background/vault-service.js';
import './clipboard-service.js';
import * as appfill from './appfill-service.js';
import { AkariError } from '../../src/shared/errors.js';
import { ERR, MSG } from '../../src/shared/messages.js';
import * as ipc from './ipc.js';

const shim = globalThis.__akariDesktopShim;
if (!shim) throw new Error('chrome.js must run before services.js');

/** Message types that only the extension can handle (page autofill and passkeys). */
export const UNAVAILABLE_TYPES = Object.freeze(
  Object.values(MSG).filter((t) => typeof t === 'string' && (t.startsWith('autofill/') || t.startsWith('passkey/'))),
);

for (const type of UNAVAILABLE_TYPES) {
  register(type, () => { throw new AkariError(ERR.FORBIDDEN, `Not available on desktop: ${type}`); }, { from: 'extension' });
}

// Events from Rust: the auto-lock alarm, lock requests (tray, Win+L, sleep),
// and what filling another app needs from the vault.
const lockNote = await ipc.subscribe((event) => {
  if (event?.type === 'alarm' && typeof event.name === 'string') {
    shim.fireAlarm(event.name);
  } else if (event?.type === 'lock') {
    shim.sendMessage({ type: MSG.VAULT_LOCK }).catch((e) => console.error('[akari-desktop] lock failed', e?.message));
  } else if (event?.type === 'appfill') {
    // Never log the event or the answer: the answer may hold a password.
    appfill.answer(event, { reply: ipc.appfillReply, sendMessage: shim.sendMessage })
      .catch((e) => console.error('[akari-desktop] appfill reply failed', e?.code || 'ERROR'));
  } else if (event?.type === 'lockNote') {
    appfill.showLockNote(shim, globalThis.__akariPlatform, event.text);
  }
});
// Before the router starts, so the first lock screen already shows the note.
if (typeof lockNote === 'string') appfill.adoptStartNote(shim, globalThis.__akariPlatform, lockNote);

export const appVersion = await ipc.appVersion();

installRouter();
