// Akari Desktop: loads the background services that run on the desktop and
// starts the router. Loaded by chrome.js through import() after IPC is ready.
//
// Loaded: router, vault-service (and what it imports), the desktop clipboard
// service. Not loaded: sw.js, autofill-service, passkey-service, clipboard.js,
// badge.js. They register handlers or touch chrome.* APIs that do not exist
// here as soon as they are imported (docs/UI-SHARING.md §3.7).

import { register, installRouter } from '../../src/background/router.js';
import '../../src/background/vault-service.js';
import './clipboard-service.js';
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

// Events from Rust: the auto-lock alarm, and lock requests (tray, Win+L, sleep).
await ipc.subscribe((event) => {
  if (event?.type === 'alarm' && typeof event.name === 'string') {
    shim.fireAlarm(event.name);
  } else if (event?.type === 'lock') {
    shim.sendMessage({ type: MSG.VAULT_LOCK }).catch((e) => console.error('[akari-desktop] lock failed', e?.message));
  }
});

export const appVersion = await ipc.appVersion();

installRouter();
