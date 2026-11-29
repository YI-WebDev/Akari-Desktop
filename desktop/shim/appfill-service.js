// Akari Desktop: answers the requests Rust makes for filling another app
// (docs/APP-FILL.md §9.7). Rust asks over the events channel with a one-time
// id; the answer goes back with the `appfill_reply` command.
//
// - Only the four requests in REQUESTS exist. Anything else gets no answer.
// - Nothing here is registered with Akari's message router, so the popup UI
//   (or anything else that can call chrome.runtime.sendMessage) cannot reach
//   these handlers. Only services.js calls answer(), for events from Rust.
// - The vault is read through what vault-service exports. A link is saved
//   through Akari's own `vault/linkApp` message, so it goes through cleanApp.
// - An error is sent as its code only, never as a message or a value.

import { isLocked, readData, mutateData, touchActivity, getSettings } from '../../src/background/vault-service.js';
import { hostnameOf } from '../../src/shared/domain.js';
import { generateTotp } from '../../src/lib/totp.js';
import { ERR, MSG } from '../../src/shared/messages.js';

export const REQUESTS = Object.freeze(['appfill/index', 'appfill/secret', 'appfill/used', 'appfill/link']);

const fail = (code) => Object.assign(new Error(code), { code });
const isLogin = (it) => (it?.type ?? 'login') === 'login';
const text = (v) => (typeof v === 'string' ? v : '');
const time = (v) => (Number.isFinite(v) ? v : null);

/** One login as Rust may see it: no password, no code, no note, no history. */
function summarize(it) {
  const host = hostnameOf(it.url);
  return {
    id: it.id,
    // Like the extension's summarize(): the host stands in for an empty title.
    title: text(it.title) || host,
    username: text(it.username),
    host,
    hue: Number.isFinite(it.hue) ? it.hue : 0,
    hasPassword: text(it.password) !== '',
    hasTotp: !!it.totp,
    vault: typeof it.vault === 'string' ? it.vault : null,
    apps: (Array.isArray(it.apps) ? it.apps : [])
      .filter((a) => a && typeof a.exe === 'string')
      .map((a) => ({ exe: a.exe, signer: typeof a.signer === 'string' ? a.signer : null, title: typeof a.title === 'string' ? a.title : null })),
    lastUsedAt: time(it.lastUsedAt),
    updatedAt: time(it.updatedAt),
  };
}

async function findLogin(itemId) {
  if (typeof itemId !== 'string' || !itemId) throw fail(ERR.INVALID);
  const data = await readData();
  const item = data.items.find((it) => isLogin(it) && it.id === itemId);
  if (!item) throw fail(ERR.NOT_FOUND);
  return item;
}

const HANDLERS = {
  /** Logins only (items in the trash are not in `items`). Locked: no rows. */
  async 'appfill/index'() {
    const { language, theme } = await getSettings();
    const ui = { language, theme };
    if (await isLocked()) return { locked: true, ui, items: [] };
    const data = await readData();
    return { locked: false, ui, items: data.items.filter((it) => isLogin(it) && typeof it.id === 'string').map(summarize) };
  },

  /** Exactly what was asked: the login's two values, or one code. */
  async 'appfill/secret'({ itemId, kind }) {
    if (kind !== 'login' && kind !== 'totp') throw fail(ERR.INVALID);
    // Using a login counts as activity, like the extension's fill does.
    await touchActivity();
    const item = await findLogin(itemId);
    if (kind === 'login') return { username: text(item.username), password: text(item.password) };
    if (!item.totp) throw fail(ERR.NOT_FOUND);
    // The code is worked out here; the authenticator secret never leaves the page.
    return { code: await generateTotp(item.totp) };
  },

  /** After a fill that worked: when it was last used. `updatedAt` stays. */
  async 'appfill/used'({ itemId }) {
    if (typeof itemId !== 'string' || !itemId) throw fail(ERR.INVALID);
    await mutateData((draft) => {
      const it = draft.items.find((i) => isLogin(i) && i.id === itemId);
      if (!it) throw fail(ERR.NOT_FOUND);
      it.lastUsedAt = Date.now();
    });
    return {};
  },

  /** "Link this app": Akari's own message, so its rules for `apps` apply. */
  async 'appfill/link'({ itemId, app }, sendMessage) {
    // The title is never taken from the window (APP-FILL.md §8.6).
    const res = await sendMessage({ type: MSG.VAULT_LINK_APP, itemId, app: { exe: app?.exe, signer: app?.signer ?? null, title: null } });
    if (!res?.ok) throw fail(typeof res?.error?.code === 'string' ? res.error.code : ERR.INTERNAL);
    return { added: res.data?.added === true };
  },
};

/**
 * Handles one event from Rust. `reply(reqId, ok, data, error)` sends the
 * answer; `sendMessage` is the page's own chrome.runtime.sendMessage.
 */
export async function answer(event, { reply, sendMessage }) {
  const reqId = event?.reqId;
  const handler = Object.hasOwn(HANDLERS, event?.request) ? HANDLERS[event.request] : null;
  if (typeof reqId !== 'string' || !handler) return;
  let data;
  try {
    data = await handler(event, sendMessage);
  } catch (e) {
    await reply(reqId, false, null, typeof e?.code === 'string' ? e.code : ERR.INTERNAL);
    return;
  }
  await reply(reqId, true, data, null);
}

// ---- the note on the lock screen ---------------------------------------

// Akari's lock screen reads platform.lockNote() when it is drawn (lockHint()
// in lock.js): when the page starts, after an error once the user types, and
// so on. A note that arrives while the lock screen is already on screen would
// not show, so it is also put into the same line the same way lock.js does
// (plain text). A line that shows an error is left alone; Akari draws the note
// itself when it redraws the hint.
//
// Taking the note off: whoever drew it (this file or Akari), if the line
// still shows exactly the last note, it goes, and the hint that was there
// before comes back. When Akari drew it, there was no hint before it: Akari's
// idle hint is its own wording and cannot be rebuilt here, so the line is left
// empty until Akari's next redraw. Any other text in the line is Akari's and
// is never touched.
let lastNote = null;
let hintBefore = null;

function lockLine() {
  const gate = globalThis.document?.getElementById?.('gate');
  const line = globalThis.document?.getElementById?.('lockStatus');
  if (!gate || !line || !gate.classList.contains('on') || gate.dataset.mode !== 'lock' || line.classList.contains('err')) return null;
  return line;
}

/** The note handed over when the page starts (events_subscribe); Akari draws it itself. */
export function adoptStartNote(shim, platform, value) {
  shim.setLockNote(typeof value === 'string' ? value : null);
  lastNote = platform.lockNote() || null;
  hintBefore = null;
}

export function showLockNote(shim, platform, value) {
  shim.setLockNote(typeof value === 'string' ? value : null);
  const note = platform.lockNote() || null;
  const line = lockLine();
  if (note) {
    if (line) {
      // Keep the hint only if it is Akari's text, not a note drawn earlier.
      if (hintBefore === null && line.textContent !== lastNote) hintBefore = line.textContent;
      line.textContent = note;
    }
    lastNote = note;
    return;
  }
  if (line && lastNote !== null && line.textContent === lastNote) line.textContent = hintBefore ?? '';
  lastNote = null;
  hintBefore = null;
}
