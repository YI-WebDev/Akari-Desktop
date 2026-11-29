/*
 * Akari Desktop: the chrome.* shim.
 *
 * A classic (non-module) script that build-frontend.mjs injects into
 * dist/src/popup/popup.html before every Akari script, so `globalThis.chrome`
 * exists before popup.js and vault-service.js are evaluated.
 * See docs/UI-SHARING.md §3 and docs/ARCHITECTURE.md §4-5.
 *
 * - storage.local / storage.session / alarms / tabs.create go to Rust (ipc.js).
 * - runtime.sendMessage is delivered to the router in this same page, with the
 *   message and the response copied through JSON like the extension does.
 * - The background services are loaded by services.js once IPC is ready.
 */
(() => {
  'use strict';

  const RUNTIME_ID = 'akari-desktop';
  const KEEP_KEY = 'akari.keep';
  const SERVICES_TIMEOUT_MS = 10000;

  const script = document.currentScript;
  const base = script && script.src ? script.src : location.href;
  const moduleUrl = (name) => new URL(name, base).href;

  const clone = (value) => (value === undefined ? undefined : JSON.parse(JSON.stringify(value)));

  function makeEvent(name) {
    const listeners = new Set();
    const event = Object.freeze({
      addListener: (fn) => { if (typeof fn === 'function') listeners.add(fn); },
      removeListener: (fn) => { listeners.delete(fn); },
      hasListener: (fn) => listeners.has(fn),
      hasListeners: () => listeners.size > 0,
    });
    const fire = (...args) => {
      for (const fn of [...listeners]) {
        try {
          const r = fn(...args);
          if (r && typeof r.catch === 'function') r.catch((e) => console.error(`[akari-desktop] ${name} listener failed`, e));
        } catch (e) {
          console.error(`[akari-desktop] ${name} listener failed`, e);
        }
      }
    };
    return { event, fire, listeners };
  }

  function withTimeout(promise, ms, what) {
    let timer;
    const timeout = new Promise((_, reject) => {
      timer = setTimeout(() => reject(new Error(`${what} did not finish in ${ms} ms`)), ms);
    });
    return Promise.race([promise, timeout]).finally(() => clearTimeout(timer));
  }

  // IPC first; the services need storage while they load, so storage only waits for IPC.
  const ipcReady = import(moduleUrl('./ipc.js'));
  let manifestVersion = null;
  const servicesReady = withTimeout(
    ipcReady.then(() => import(moduleUrl('./services.js'))),
    SERVICES_TIMEOUT_MS,
    'Loading the Akari services',
  ).then((services) => {
    manifestVersion = services.appVersion;
    return services;
  });
  servicesReady.catch((e) => console.error('[akari-desktop] services failed to load', e?.message));

  // ---- runtime ----------------------------------------------------------
  const onMessage = makeEvent('runtime.onMessage');

  async function sendMessage(message) {
    await servicesReady;
    const msg = clone(message);
    const type = msg && typeof msg.type === 'string' ? msg.type : '(no type)';
    const sender = Object.freeze({ id: RUNTIME_ID, url: location.href });
    return new Promise((resolve, reject) => {
      let settled = false;
      let waiting = false;
      const sendResponse = (response) => {
        if (settled) return;
        settled = true;
        try {
          resolve(clone(response));
        } catch (e) {
          reject(e);
        }
      };
      for (const fn of [...onMessage.listeners]) {
        let r;
        try {
          r = fn(clone(msg), sender, sendResponse);
        } catch (e) {
          console.error('[akari-desktop] runtime.onMessage listener failed', e);
          continue;
        }
        if (r === true) waiting = true;
      }
      if (!settled && !waiting) {
        settled = true;
        reject(new Error(`No handler for ${type}`));
      }
    });
  }

  const runtime = {
    id: RUNTIME_ID,
    lastError: undefined,
    getURL: (path = '') => `${location.origin}/${String(path).replace(/^\/+/, '')}`,
    getManifest: () => {
      if (!manifestVersion) throw new Error('The app version is not loaded yet');
      return { name: 'Akari', version: manifestVersion, manifest_version: 3 };
    },
    sendMessage,
    onMessage: onMessage.event,
  };

  // ---- storage ----------------------------------------------------------
  const onChanged = makeEvent('storage.onChanged');

  function keyList(keys) {
    if (typeof keys === 'string') return [keys];
    if (Array.isArray(keys)) return keys.map(String);
    if (keys && typeof keys === 'object') return Object.keys(keys);
    throw new TypeError('storage.get(null) is not supported on Akari Desktop');
  }

  const defaultsOf = (keys) => (keys && typeof keys === 'object' && !Array.isArray(keys) ? keys : {});

  function entriesOf(items) {
    if (!items || typeof items !== 'object' || Array.isArray(items)) throw new TypeError('storage.set expects an object');
    return Object.entries(items);
  }

  const local = Object.freeze({
    async get(keys) {
      const ipc = await ipcReady;
      const list = keyList(keys);
      const plain = list.filter((k) => k !== KEEP_KEY);
      const out = plain.length ? await ipc.storageGet(plain) : {};
      if (list.includes(KEEP_KEY)) {
        const kept = await ipc.keepGet();
        if (kept) out[KEEP_KEY] = kept;
      }
      for (const [k, v] of Object.entries(defaultsOf(keys))) if (!(k in out)) out[k] = v;
      return out;
    },
    async getKeys() {
      const ipc = await ipcReady;
      return ipc.storageGetKeys();
    },
    async set(items) {
      const ipc = await ipcReady;
      // One key at a time, in order (Akari relies on "attachment, then record").
      for (const [key, value] of entriesOf(items)) {
        if (key === KEEP_KEY) await ipc.keepSet(value);
        else await ipc.storageSet(key, value);
      }
    },
    async remove(keys) {
      const ipc = await ipcReady;
      const list = keyList(keys);
      const plain = list.filter((k) => k !== KEEP_KEY);
      if (plain.length) await ipc.storageRemove(plain);
      if (list.includes(KEEP_KEY)) await ipc.keepRemove();
    },
    setAccessLevel: async () => {},
  });

  const session = Object.freeze({
    async get(keys) {
      const ipc = await ipcReady;
      const out = {};
      for (const key of keyList(keys)) {
        const value = await ipc.sessionGet(key);
        if (value !== null && value !== undefined) out[key] = value;
      }
      for (const [k, v] of Object.entries(defaultsOf(keys))) if (!(k in out)) out[k] = v;
      return out;
    },
    async set(items) {
      const ipc = await ipcReady;
      const changes = {};
      for (const [key, value] of entriesOf(items)) {
        await ipc.sessionSet(key, value);
        changes[key] = { newValue: clone(value) };
      }
      onChanged.fire(changes, 'session');
    },
    async remove(keys) {
      const ipc = await ipcReady;
      const changes = {};
      for (const key of keyList(keys)) {
        await ipc.sessionRemove(key);
        changes[key] = { newValue: undefined };
      }
      onChanged.fire(changes, 'session');
    },
    setAccessLevel: async () => {},
  });

  const storage = Object.freeze({ local, session, onChanged: onChanged.event });

  // ---- alarms -----------------------------------------------------------
  const onAlarm = makeEvent('alarms.onAlarm');

  const alarms = Object.freeze({
    async create(name, info = {}) {
      const ipc = await ipcReady;
      const minutes = Number(info.delayInMinutes);
      if (!Number.isFinite(minutes) || minutes <= 0) throw new TypeError('alarms.create needs delayInMinutes');
      await ipc.alarmCreate(String(name), Math.round(minutes * 60000));
    },
    async clear(name) {
      const ipc = await ipcReady;
      return ipc.alarmClear(String(name));
    },
    onAlarm: onAlarm.event,
  });

  // ---- i18n / tabs --------------------------------------------------------
  const i18n = Object.freeze({ getUILanguage: () => navigator.language || 'en' });

  const tabs = Object.freeze({
    // No tabs on the desktop. Akari hides the autofill UI the same way it does
    // for non-web tabs (popup/controllers/autofill.js). docs/UI-SHARING.md §3.8.
    query: async () => [],
    // Opens http(s) links in the default browser. Never throws: Akari does not
    // await these calls (popup/views/detail.js, generator.js).
    create(props = {}) {
      return ipcReady
        .then((ipc) => ipc.openExternal(String(props.url ?? '')))
        .catch((e) => console.warn('[akari-desktop] could not open the link:', e?.code || 'ERROR'))
        .then(() => undefined);
    },
  });

  // Add to the existing object (WebView2 puts chrome.webview there).
  const chrome = globalThis.chrome && typeof globalThis.chrome === 'object' ? globalThis.chrome : {};
  Object.assign(chrome, { runtime, storage, alarms, i18n, tabs });
  globalThis.chrome = chrome;

  // ---- platform layer (Akari's shared/platform.js reads this once) --------
  // docs/upstream-changes.md U1. Akari builds without platform.js ignore it.
  const MAX_SAVE_BYTES = 64 * 1024 * 1024;
  const MAX_FILE_NAME_CHARS = 255;

  // A suggested name for the save dialog that Rust accepts (commands.rs
  // validate_file_name). Akari keeps attachment names from other systems as
  // they are (e.g. "memo: 2026.txt"); the extension's browser fixes such names
  // when downloading, so do the same here instead of failing.
  function safeFileName(name) {
    let s = String(name ?? '');
    if (typeof s.toWellFormed === 'function') s = s.toWellFormed();
    s = s.replace(/[<>:"/\\|?*\u0000-\u001f\u007f-\u009f]/g, '_');
    s = Array.from(s).slice(0, MAX_FILE_NAME_CHARS).join('').replace(/[. ]+$/, '');
    return s.replace(/[. ]/g, '') ? s : 'download';
  }
  // Settings page row (Akari reads name and desc when it shows them, after the
  // UI language is set on <html lang>). The page itself is settings-page.js.
  const SETTINGS_ROW = {
    ja: { name: 'デスクトップ', desc: 'ほかのアプリへの入力・ロック・起動・ショートカット' },
    en: { name: 'Desktop', desc: 'Filling other apps, locking, startup, shortcut' },
  };
  const rowText = () => SETTINGS_ROW[document.documentElement?.lang === 'en' ? 'en' : 'ja'];

  // Why the lock screen is shown (phase 4: filling another app). Plain text,
  // capped; Akari shows it with textContent in place of the auto-lock hint.
  const LOCK_NOTE_MAX = 200;
  let lockNote = null;
  function setLockNote(text) {
    if (typeof text !== 'string') { lockNote = null; return; }
    const clean = Array.from(text.replace(/[\u0000-\u001f\u007f-\u009f\u2028\u2029]+/g, ' ').trim()).slice(0, LOCK_NOTE_MAX).join('');
    lockNote = clean || null;
  }

  globalThis.__akariPlatform = Object.freeze({
    kind: 'desktop',
    can: Object.freeze({
      autofill: false,
      passkeyPage: false,
      // Filling works (the shortcut), but nothing in Akari's own screens is
      // switched on by it yet: "link this app" is not offered.
      appFill: false,
      captureQr: false,
      startFromBackup: true,
    }),
    /** Native save dialog. true = saved, false = the user cancelled. Throws on failure. */
    async saveFile(name, blob) {
      const ipc = await ipcReady;
      const buffer = await blob.arrayBuffer();
      if (buffer.byteLength > MAX_SAVE_BYTES) throw Object.assign(new Error('The file is too large'), { code: 'QUOTA' });
      const res = await ipc.saveFile(safeFileName(name), new Uint8Array(buffer));
      return res?.saved === true;
    },
    /** Writes the clipboard in Rust; secrets stay out of the clipboard history. */
    async copy(value, { secret = false } = {}) {
      const ipc = await ipcReady;
      await ipc.clipboardCopy(String(value), secret === true);
    },
    /** The first-run "start from an Akari backup" page (docs/UI-SHARING.md §9.2). */
    async startFromBackup() {
      location.assign(new URL('../../desktop/views/restore.html', location.href).href);
    },
    /** A page inside Akari's settings sheet (docs/UI-SHARING.md §9.2). */
    settingsPage: Object.freeze({
      get name() { return rowText().name; },
      get desc() { return rowText().desc; },
      async open(container) {
        const page = await import(moduleUrl('../views/settings-page.js'));
        await page.renderSettingsPage(container);
      },
    }),
    lockNote: () => lockNote,
  });

  // Hooks for services.js only (not part of chrome.*).
  globalThis.__akariDesktopShim = Object.freeze({
    fireAlarm: (name) => onAlarm.fire({ name: String(name), scheduledTime: Date.now() }),
    setLockNote,
    sendMessage,
  });
})();
