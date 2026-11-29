// Akari Desktop: handles `clipboard/scheduleClear` in place of the extension's
// background/clipboard.js (which needs an offscreen document).
//
// The timer and the clearing run in Rust (clipboard_schedule_clear), so they
// work when the window is not focused and survive a page reload. Rust clears
// only if the clipboard still holds what Akari wrote (docs/ARCHITECTURE.md §11).
// The write itself goes through platform.copy (clipboard_copy), which adds the
// clipboard-history exclusion formats for secrets.

import { register } from '../../src/background/router.js';
import { getSettings } from '../../src/background/vault-service.js';
import { AkariError } from '../../src/shared/errors.js';
import { ERR, MSG } from '../../src/shared/messages.js';
import { clipboardScheduleClear } from './ipc.js';

const MAX_SECONDS = 3600;

export async function scheduleClear(msg = {}) {
  let seconds = msg.seconds;
  if (seconds == null) seconds = (await getSettings()).clipboardClearSeconds;
  if (!Number.isFinite(seconds) || seconds < 0 || seconds > MAX_SECONDS) throw new AkariError(ERR.INVALID, 'Invalid seconds');
  if (seconds === 0) return {};
  await clipboardScheduleClear(seconds);
  return {};
}

register(MSG.CLIPBOARD_SCHEDULE_CLEAR, (msg) => scheduleClear(msg), { from: 'extension' });
