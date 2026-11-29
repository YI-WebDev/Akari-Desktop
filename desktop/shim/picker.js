/*
 * Akari Desktop: the shim of the candidate window (docs/UI-SHARING.md §9.2).
 *
 * A classic script, loaded before Akari's content/i18n-page.js. It provides
 * the only two chrome.* calls that file makes, and the window's way to Rust:
 *
 * - chrome.runtime.sendMessage: answers `settings/language` from the `ui` of
 *   the view Rust hands out; every other message is refused. There is no
 *   vault service in this window.
 * - chrome.i18n.getUILanguage: navigator.language.
 * - __akariPicker: invoke (this window's own commands only; Rust and the
 *   capability file refuse the rest), the current view, and "look again"
 *   pings from Rust. No secret ever comes this way.
 */
(() => {
  'use strict';

  const script = document.currentScript;
  const base = script && script.src ? script.src : location.href;
  const core = import(new URL('../../vendor/tauri-api/core.js', base).href);
  const POLL_MS = 500;

  function toError(e) {
    const err = new Error(typeof e?.message === 'string' ? e.message : String(e));
    err.code = typeof e?.code === 'string' ? e.code : 'INTERNAL';
    return err;
  }

  async function invoke(cmd, args) {
    const { invoke: call } = await core;
    try {
      return await call(cmd, args);
    } catch (e) {
      throw toError(e);
    }
  }

  // "Look again": Rust sends no data over the channel, only that the view changed.
  const listeners = new Set();
  let pings = 0;
  let wake = null;
  const subscribed = core.then(({ Channel, invoke: call }) => {
    const channel = new Channel();
    channel.onmessage = () => {
      pings++;
      if (wake) wake();
      for (const fn of [...listeners]) {
        try {
          fn();
        } catch (e) {
          console.error('[akari-picker] listener failed', e?.message);
        }
      }
    };
    return call('appfill_subscribe', { channel });
  });
  subscribed.catch((e) => console.error('[akari-picker] could not subscribe', e?.code || 'ERROR'));

  const view = () => invoke('appfill_view');

  // The window is put on screen before Rust knows what to show (so it can
  // still take the foreground); until then the view is null.
  async function firstView() {
    await subscribed.catch(() => {});
    for (;;) {
      const seen = pings;
      const got = await view();
      if (got) return got;
      if (pings === seen) {
        await new Promise((resolve) => {
          const timer = setTimeout(resolve, POLL_MS);
          wake = () => {
            clearTimeout(timer);
            resolve();
          };
        });
        wake = null;
      }
    }
  }
  const first = firstView();
  first.catch((e) => console.error('[akari-picker] no view', e?.code || 'ERROR'));

  // One promise for everybody who asks: i18n-page.js registers on it first,
  // so the language and the theme are set before picker-view.js draws.
  const language = first.then((v) => ({ ok: true, data: { language: v?.ui?.language, theme: v?.ui?.theme } }));

  const chrome = globalThis.chrome && typeof globalThis.chrome === 'object' ? globalThis.chrome : {};
  Object.assign(chrome, {
    runtime: Object.freeze({
      sendMessage: (message) => (message?.type === 'settings/language'
        ? language
        : Promise.reject(new Error('Not available in the candidate window'))),
    }),
    i18n: Object.freeze({ getUILanguage: () => navigator.language || 'en' }),
  });
  globalThis.chrome = chrome;

  globalThis.__akariPicker = Object.freeze({
    invoke,
    view,
    first,
    language,
    onPing: (fn) => { listeners.add(fn); },
  });
})();
