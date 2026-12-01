// Akari Desktop: the "Desktop" page inside Akari's settings sheet
// (platform.settingsPage, docs/UI-SHARING.md §9.2). Akari shows the page and
// handles back / Esc / Alt+Left; this module only draws its content with
// Akari's own parts and classes. Values live in desktop.json (Rust), not in
// akari.settings. "Start at sign-in" lives nowhere but in the registry
// (HKCU ...\Run); Rust reads and writes it (docs/ARCHITECTURE.md §8.6).
//
// The shortcuts (docs/APP-FILL.md §12) are changed by pressing the new key in
// the field. Rust registers it before saving: a key Windows refuses is not
// saved, and the one that worked before stays. There are two, under the same
// rule: filling another app, and the quick search window. They are never the
// same key (Rust refuses that too: SHORTCUT_SAME).

import { h, clear } from '../../src/popup/views/dom.js';
import { toastError } from '../../src/popup/views/toast.js';
import { getLocale } from '../../src/shared/i18n.js';
import { S } from '../../src/popup/state.js';
import { autostartGet, autostartSet, desktopSettingsGet, desktopSettingsSet } from '../shim/ipc.js';
import { DEFAULT_SEARCH_SHORTCUT, DEFAULT_SHORTCUT, isValidShortcut, shortcutFromEvent } from './shortcut-rule.js';

// Desktop-only wording (docs/UI-SHARING.md §6.4); the same table pattern as restore.js.
const TEXT = {
  ja: {
    fillHead: 'ほかのアプリへの入力',
    fill: 'ほかのアプリへの入力',
    fillOn: 'ショートカットで、ほかのアプリのログインの欄に入力できます',
    fillOff: 'ほかのアプリには入力しません',
    searchHead: 'クイック検索',
    search: 'クイック検索',
    searchOn: 'ショートカットで検索の小さなウィンドウを出し、パスワード・ユーザー名・認証コードをコピーできます',
    searchOff: 'クイック検索のウィンドウは出しません',
    lockHead: 'ロック',
    sessionLock: 'Windows のロック',
    sessionLockOn: 'Win+L などで Windows をロックすると、Akari もロックします',
    sessionLockOff: 'Windows をロックしても、Akari はひらいたままです',
    suspend: 'スリープ',
    suspendOn: 'スリープや休止状態に入ると、Akari もロックします',
    suspendOff: 'スリープしても、Akari はひらいたままです',
    lockNone: 'マスターパスワードがないので、いまは何もしません。マスターパスワードを設定すると働きます',
    startHead: '起動',
    start: 'サインイン時に起動',
    startOn: 'Windows にサインインすると、Akari が起動します。ウィンドウは出さず、通知領域（トレイ）に入ります',
    startOff: 'サインインしても、Akari は起動しません',
    startBlocked: 'Windows の設定で無効になっています。Windows の「設定」→「アプリ」→「スタートアップ」で、Akari をオンにしてください',
    startLoadFail: 'サインイン時の起動の設定を読み取れませんでした',
    on: 'オン',
    off: 'オフ',
    keyHead: 'ショートカット',
    key: '候補を出すキー',
    keyNew: '新しいキー',
    keyPress: 'ここを選んで、新しいキーを押す',
    keyHint: 'ほかのアプリの入力欄にカーソルを置いてこのキーを押すと、候補が出ます',
    keyRule: '使えるのは、Ctrl か Alt と F1〜F11・F13〜F24、または Ctrl+Shift か Shift+Alt と英字・数字の組み合わせです',
    keyOff: 'ほかのアプリへの入力がオフのあいだは、このキーは使いません',
    keyReset: '既定に戻す',
    keyBad: 'このキーは使えません（{key}）',
    keyInUse: 'このショートカット（{key}）は、ほかのアプリが使っているため登録できませんでした。別のキーを選んでください',
    keyFailed: 'このショートカット（{key}）を登録できませんでした。別のキーを選んでください',
    keySame: 'もう一方のショートカットと同じキー（{key}）は使えません。別のキーを選んでください',
    searchKey: '検索を出すキー',
    searchKeyHint: 'どのアプリを使っていても、このキーで検索のウィンドウが出ます。もう一度押すと閉じます',
    searchKeyOff: 'クイック検索がオフのあいだは、このキーは使いません',
    searchKeySame: 'このキー（{key}）は「候補を出すキー」と同じため、使っていません。別のキーを選んでください',
    loadFail: 'デスクトップの設定を読み込めませんでした',
    saveFail: '設定を保存できませんでした',
  },
  en: {
    fillHead: 'Filling other apps',
    fill: 'Fill other apps',
    fillOn: 'Use the shortcut to fill login fields in other apps',
    fillOff: 'Akari does not fill other apps',
    searchHead: 'Quick search',
    search: 'Quick search',
    searchOn: 'Use the shortcut to open a small search window and copy a password, a user name or a verification code',
    searchOff: 'The quick search window is not used',
    lockHead: 'Lock',
    sessionLock: 'Windows lock',
    sessionLockOn: 'Akari locks when you lock Windows, for example with Win+L',
    sessionLockOff: 'Akari stays unlocked when you lock Windows',
    suspend: 'Sleep',
    suspendOn: 'Akari locks when the PC sleeps or hibernates',
    suspendOff: 'Akari stays unlocked when the PC sleeps',
    lockNone: 'Does nothing while there is no master password. Takes effect once you set one',
    startHead: 'Startup',
    start: 'Start at sign-in',
    startOn: 'Akari starts when you sign in to Windows. It opens no window and stays in the notification area (tray)',
    startOff: 'Akari does not start when you sign in',
    startBlocked: 'Turned off in Windows settings. Turn Akari on in Windows Settings > Apps > Startup',
    startLoadFail: 'Could not read the start-at-sign-in setting',
    on: 'On',
    off: 'Off',
    keyHead: 'Shortcut',
    key: 'Show suggestions',
    keyNew: 'New key',
    keyPress: 'Select this, then press the new key',
    keyHint: 'Put the cursor in a field of another app and press this key to see suggestions',
    keyRule: 'Allowed: Ctrl or Alt with F1-F11 or F13-F24, or Ctrl+Shift or Shift+Alt with a letter or a digit',
    keyOff: 'While filling other apps is off, this key is not used',
    keyReset: 'Back to the default',
    keyBad: 'This key cannot be used ({key})',
    keyInUse: 'This shortcut ({key}) could not be registered because another app uses it. Choose another key',
    keyFailed: 'This shortcut ({key}) could not be registered. Choose another key',
    keySame: 'The other shortcut already uses this key ({key}). Choose another key',
    searchKey: 'Open the search',
    searchKeyHint: 'Press this key in any app to open the search window. Press it again to close it',
    searchKeyOff: 'While the quick search is off, this key is not used',
    searchKeySame: 'This key ({key}) is not used because "Show suggestions" has it. Choose another key',
    loadFail: 'Could not load the desktop settings',
    saveFail: 'Could not save the setting',
  },
};

// `store: 'registry'` is start at sign-in; the others are keys of desktop.json.
const TOGGLES = [
  { key: 'appFill', label: 'fill', on: 'fillOn', off: 'fillOff', group: 'fill' },
  { key: 'quickSearch', label: 'search', on: 'searchOn', off: 'searchOff', group: 'search' },
  { key: 'lockOnSessionLock', label: 'sessionLock', on: 'sessionLockOn', off: 'sessionLockOff', group: 'lock' },
  { key: 'lockOnSuspend', label: 'suspend', on: 'suspendOn', off: 'suspendOff', group: 'lock' },
  { key: 'autostart', label: 'start', on: 'startOn', off: 'startOff', group: 'start', store: 'registry' },
];

let uid = 0;

export async function renderSettingsPage(container) {
  const text = TEXT[getLocale() === 'en' ? 'en' : 'ja'];
  const say = (key, vars = {}) => String(text[key] ?? key).replace(/\{(\w+)\}/g, (m, k) => (k in vars ? String(vars[k]) : m));
  let values;
  try {
    values = await desktopSettingsGet();
  } catch (e) {
    clear(container);
    container.append(h('p', { class: 'set-warn', role: 'alert' }, say('loadFail'), e?.code ? ` (${e.code})` : ''));
    return;
  }
  // Start at sign-in: off by default; a registry that cannot be read shows as
  // off with a note, and the rest of the page still works.
  let autostart = { enabled: false, disabledByWindows: false };
  let autostartNote = null;
  try {
    autostart = await autostartGet();
  } catch (e) {
    autostartNote = say('startLoadFail') + (e?.code ? ` (${e.code})` : '');
  }
  values = { ...values, autostart: autostart.enabled === true };

  const group = (head, ...rows) => {
    const id = `dsHead${++uid}`;
    return h('section', { class: 'set-group', 'aria-labelledby': id },
      h('h2', { id, class: 'set-head' }, head),
      h('div', { class: 'set-box' }, ...rows));
  };

  function toggleRow(spec) {
    const labelId = `dsLabel${++uid}`;
    const hintId = `dsHint${++uid}`;
    const hint = h('p', { id: hintId, class: 'set-hint' });
    // Only start at sign-in has a note: Windows' own switch is off, or the registry could not be read.
    const note = spec.store === 'registry' ? h('p', { class: 'set-warn', role: 'status' }) : null;
    const buttons = [true, false].map((v) => h('button', { type: 'button', role: 'radio', 'aria-checked': 'false' }, say(v ? 'on' : 'off')));
    const paint = () => {
      buttons.forEach((b, i) => {
        const checked = values[spec.key] === (i === 0);
        b.setAttribute('aria-checked', String(checked));
        b.tabIndex = checked ? 0 : -1;
      });
      // Without a master password nothing locks: a switch that is on waits until one is set.
      // Off already says the truth ("stays unlocked").
      const on = values[spec.key];
      hint.textContent = say(spec.group === 'lock' && S.passwordless && on ? 'lockNone' : on ? spec.on : spec.off);
      if (note) {
        note.textContent = autostartNote || (autostart.disabledByWindows ? say('startBlocked') : '');
        note.hidden = !note.textContent;
      }
    };
    let busy = false;
    buttons.forEach((b, i) => b.addEventListener('click', async () => {
      const value = i === 0;
      if (busy || values[spec.key] === value) return;
      busy = true;
      buttons.forEach((x) => { x.disabled = true; });
      try {
        if (spec.store === 'registry') {
          autostart = await autostartSet(value);
          autostartNote = null;
          values = { ...values, autostart: autostart.enabled === true };
        } else {
          values = { ...(await desktopSettingsSet({ [spec.key]: value })), autostart: values.autostart };
        }
      } catch (e) {
        toastError(say('saveFail'), e?.code || '');
      } finally {
        busy = false;
        buttons.forEach((x) => { x.disabled = false; });
        paint();
        // Switching "fill other apps" or the search changes what the shortcut rows say.
        paintKeys();
        b.focus({ preventScroll: true });
      }
    }));
    const chips = h('div', { class: 'chips', role: 'radiogroup', 'aria-labelledby': labelId, 'aria-describedby': hintId },
      h('span', { class: 'chip-set' }, ...buttons));
    // Left / Right move between On and Off like a radio group.
    // Alt+Left is Akari's "back" (settings.js), so modified keys pass through untouched.
    chips.addEventListener('keydown', (e) => {
      if (e.altKey || e.ctrlKey || e.metaKey || e.shiftKey || e.isComposing) return;
      if (e.key !== 'ArrowLeft' && e.key !== 'ArrowRight') return;
      e.preventDefault();
      const next = buttons[buttons.indexOf(document.activeElement) === 0 ? 1 : 0];
      next.focus();
      next.click();
    });
    paint();
    return h('div', { class: 'set-row' },
      h('span', { id: labelId, class: 'set-label' }, say(spec.label)),
      h('div', { class: 'set-body' }, chips, hint, note));
  }

  // ---- the shortcuts ------------------------------------------------------
  // `field` / `error` are the keys of desktop_settings_get; `feature` is the switch that uses the key.
  const KEYS = [
    { field: 'shortcut', error: 'shortcutError', def: DEFAULT_SHORTCUT, feature: 'appFill', label: 'key', hint: 'keyHint', off: 'keyOff', same: 'keySame' },
    { field: 'searchShortcut', error: 'searchShortcutError', def: DEFAULT_SEARCH_SHORTCUT, feature: 'quickSearch', label: 'searchKey', hint: 'searchKeyHint', off: 'searchKeyOff', same: 'searchKeySame' },
  ];
  const keyOf = (spec) => values[spec.field] || spec.def;
  const editors = [];
  const paintKeys = () => editors.forEach((editor) => editor.paint());

  function keyEditor(spec) {
    const other = KEYS.find((k) => k !== spec);
    const nowId = `dsLabel${++uid}`;
    const newId = `dsLabel${++uid}`;
    const ruleId = `dsHint${++uid}`;
    const shown = h('span', { class: 'kbd', 'aria-labelledby': nowId });
    const hint = h('p', { class: 'set-hint' });
    const warn = h('p', { class: 'set-warn', role: 'alert' });
    // Read-only: nothing is typed into it, it only hears the key press.
    const field = h('input', {
      type: 'text', class: 'field', readonly: '', autocomplete: 'off', spellcheck: 'false',
      placeholder: say('keyPress'), 'aria-labelledby': newId, 'aria-describedby': ruleId,
    });
    const reset = h('button', { type: 'button', class: 'btn-mini' }, say('keyReset'));
    // What Rust (or the rule) refused last, until the next try.
    let refused = null;
    let busy = false;

    function paint() {
      const current = keyOf(spec);
      shown.textContent = current;
      hint.textContent = say(values[spec.feature] ? spec.hint : spec.off);
      reset.disabled = busy || values[spec.field] == null;
      field.disabled = busy;
      const error = values[spec.error];
      const stored = error === 'IN_USE' ? say('keyInUse', { key: current })
        : error === 'SAME' ? say(spec.same, { key: current })
          : error ? say('keyFailed', { key: current }) : '';
      warn.textContent = refused || stored;
      warn.hidden = !warn.textContent;
    }

    async function save(shortcut) {
      if (busy) return;
      busy = true;
      refused = null;
      paint();
      try {
        values = { ...(await desktopSettingsSet({ [spec.field]: shortcut })), autostart: values.autostart };
      } catch (e) {
        const key = shortcut || spec.def;
        if (e?.code === 'SHORTCUT_IN_USE') refused = say('keyInUse', { key });
        else if (e?.code === 'SHORTCUT_FAILED') refused = say('keyFailed', { key });
        else if (e?.code === 'SHORTCUT_SAME') refused = say('keySame', { key });
        else toastError(say('saveFail'), e?.code || '');
      } finally {
        busy = false;
        // A key that moved can mend the other one's error too.
        paintKeys();
      }
    }

    field.addEventListener('keydown', (e) => {
      if (e.isComposing || ['Control', 'Shift', 'Alt', 'Meta'].includes(e.key)) return;
      // Keys without Ctrl or Alt (Tab, Esc) and Akari's own Alt+Left do what they always do.
      if ((!e.ctrlKey && !e.altKey) || e.key === 'ArrowLeft' || e.key === 'ArrowRight') return;
      e.preventDefault();
      e.stopPropagation();
      const shortcut = shortcutFromEvent(e);
      if (!shortcut || !isValidShortcut(shortcut)) {
        refused = say('keyBad', { key: shortcut || e.key });
        paint();
      } else if (shortcut === keyOf(spec)) {
        refused = null;
        paint();
      } else if (shortcut === keyOf(other)) {
        refused = say('keySame', { key: shortcut });
        paint();
      } else {
        // The default is stored as "no choice", so a later change of the default is followed.
        save(shortcut === spec.def ? null : shortcut);
      }
    });
    reset.addEventListener('click', () => save(null));

    editors.push({ paint });
    paint();
    return [
      h('div', { class: 'set-row' },
        h('span', { id: nowId, class: 'set-label' }, say(spec.label)),
        h('div', { class: 'set-body' }, shown, hint)),
      h('div', { class: 'set-row' },
        h('span', { id: newId, class: 'set-label' }, say('keyNew')),
        h('div', { class: 'set-body' }, field, h('p', { id: ruleId, class: 'set-hint' }, say('keyRule')), warn, reset)),
    ];
  }

  const keyRows = KEYS.flatMap(keyEditor);

  clear(container);
  container.append(
    group(say('fillHead'), ...TOGGLES.filter((s) => s.group === 'fill').map(toggleRow)),
    group(say('searchHead'), ...TOGGLES.filter((s) => s.group === 'search').map(toggleRow)),
    group(say('lockHead'), ...TOGGLES.filter((s) => s.group === 'lock').map(toggleRow)),
    group(say('startHead'), ...TOGGLES.filter((s) => s.group === 'start').map(toggleRow)),
    group(say('keyHead'), ...keyRows),
  );
}
