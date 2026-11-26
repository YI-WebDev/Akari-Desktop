// Akari Desktop: the "Desktop" page inside Akari's settings sheet
// (platform.settingsPage, docs/UI-SHARING.md §9.2). Akari shows the page and
// handles back / Esc / Alt+Left; this module only draws its content with
// Akari's own parts and classes. Values live in desktop.json (Rust), not in
// akari.settings.
//
// The shortcut is shown but cannot be changed yet (registering it is phase 4).

import { h, clear } from '../../src/popup/views/dom.js';
import { toastError } from '../../src/popup/views/toast.js';
import { getLocale } from '../../src/shared/i18n.js';
import { desktopSettingsGet, desktopSettingsSet } from '../shim/ipc.js';

// Desktop-only wording (docs/UI-SHARING.md §6.4); the same table pattern as restore.js.
const TEXT = {
  ja: {
    fillHead: 'ほかのアプリへの入力',
    fill: 'ほかのアプリへの入力',
    fillOn: 'ショートカットで、ほかのアプリのログインの欄に入力できます',
    fillOff: 'ほかのアプリには入力しません',
    lockHead: 'ロック',
    sessionLock: 'Windows のロック',
    sessionLockOn: 'Win+L などで Windows をロックすると、Akari もロックします',
    sessionLockOff: 'Windows をロックしても、Akari はひらいたままです',
    suspend: 'スリープ',
    suspendOn: 'スリープや休止状態に入ると、Akari もロックします',
    suspendOff: 'スリープしても、Akari はひらいたままです',
    on: 'オン',
    off: 'オフ',
    keyHead: 'ショートカット',
    key: '候補を出すキー',
    keyNone: '未設定',
    keyHint: 'キーの変更は、今後の版でできるようになります',
    keyError: 'このキーを登録できませんでした（{why}）',
    loadFail: 'デスクトップの設定を読み込めませんでした',
    saveFail: '設定を保存できませんでした',
  },
  en: {
    fillHead: 'Filling other apps',
    fill: 'Fill other apps',
    fillOn: 'Use the shortcut to fill login fields in other apps',
    fillOff: 'Akari does not fill other apps',
    lockHead: 'Lock',
    sessionLock: 'Windows lock',
    sessionLockOn: 'Akari locks when you lock Windows, for example with Win+L',
    sessionLockOff: 'Akari stays unlocked when you lock Windows',
    suspend: 'Sleep',
    suspendOn: 'Akari locks when the PC sleeps or hibernates',
    suspendOff: 'Akari stays unlocked when the PC sleeps',
    on: 'On',
    off: 'Off',
    keyHead: 'Shortcut',
    key: 'Show suggestions',
    keyNone: 'Not set',
    keyHint: 'Changing the key comes in a later version',
    keyError: 'Could not register this key ({why})',
    loadFail: 'Could not load the desktop settings',
    saveFail: 'Could not save the setting',
  },
};

const TOGGLES = [
  { key: 'appFill', label: 'fill', on: 'fillOn', off: 'fillOff', group: 'fill' },
  { key: 'lockOnSessionLock', label: 'sessionLock', on: 'sessionLockOn', off: 'sessionLockOff', group: 'lock' },
  { key: 'lockOnSuspend', label: 'suspend', on: 'suspendOn', off: 'suspendOff', group: 'lock' },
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
    const buttons = [true, false].map((v) => h('button', { type: 'button', role: 'radio', 'aria-checked': 'false' }, say(v ? 'on' : 'off')));
    const paint = () => {
      buttons.forEach((b, i) => {
        const checked = values[spec.key] === (i === 0);
        b.setAttribute('aria-checked', String(checked));
        b.tabIndex = checked ? 0 : -1;
      });
      hint.textContent = say(values[spec.key] ? spec.on : spec.off);
    };
    let busy = false;
    buttons.forEach((b, i) => b.addEventListener('click', async () => {
      const value = i === 0;
      if (busy || values[spec.key] === value) return;
      busy = true;
      buttons.forEach((x) => { x.disabled = true; });
      try {
        values = await desktopSettingsSet({ [spec.key]: value });
      } catch (e) {
        toastError(say('saveFail'), e?.code || '');
      } finally {
        busy = false;
        buttons.forEach((x) => { x.disabled = false; });
        paint();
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
      h('div', { class: 'set-body' }, chips, hint));
  }

  const keyRow = h('div', { class: 'set-row' },
    h('span', { class: 'set-label' }, say('key')),
    h('div', { class: 'set-body' },
      h('span', { class: 'kbd' }, values.shortcut || say('keyNone')),
      h('p', { class: 'set-hint' }, say('keyHint')),
      values.shortcutError ? h('p', { class: 'set-warn', role: 'alert' }, say('keyError', { why: values.shortcutError })) : null));

  clear(container);
  container.append(
    group(say('fillHead'), ...TOGGLES.filter((s) => s.group === 'fill').map(toggleRow)),
    group(say('lockHead'), ...TOGGLES.filter((s) => s.group === 'lock').map(toggleRow)),
    group(say('keyHead'), keyRow),
  );
}
