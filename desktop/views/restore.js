// Akari Desktop: the first-run "start from an Akari backup" page
// (docs/UI-SHARING.md §9.2). Built only from Akari's own parts and classes.
//
// Never runs twice (UI-SHARING.md §9.2 "二重に走らせない"):
// - On every pageshow it asks vault/status; with a vault it leaves for the
//   popup (location.replace, no history entry). Start stays disabled until then.
// - One submit handler for the button and Enter, guarded by a single flag.
// - After a failure it asks vault/status again before allowing a retry.

import { h, clear, svgEl } from '../../src/popup/views/dom.js';
import { logLine, setBusy } from '../../src/popup/views/io.js';
import { resolveLocale } from '../../src/shared/i18n.js';
import { MSG } from '../../src/shared/messages.js';
import { migrateAdopt } from '../shim/ipc.js';
import { MAX_BACKUP_CHARS, restore } from './restore-core.js';

const POPUP = '../../src/popup/popup.html';
const NOTICE_MS = 4000;

// Desktop-only wording (docs/UI-SHARING.md §6.4). Moves to Akari's locales with U2.
const TEXT = {
  ja: {
    sub: 'Akari のバックアップから始める',
    file: 'バックアップのファイル',
    fileNote: 'Akari の「バックアップ」で書き出した .json を選んでください。中身はそのまま、このパソコンに保存します。',
    pick: 'ファイルを選ぶ…',
    fileSub: '.json · Akari で書き出したバックアップ',
    pw: 'そのバックアップのマスターパスワード',
    go: '始める',
    cancel: 'やめる（新しく作る）',
    checking: '確かめています',
    check: 'ファイルとパスワードを確かめる',
    save: '保存する',
    unlock: '開く',
    noFile: 'ファイルを選んでください。',
    noPw: 'マスターパスワードを入れてください。',
    TOO_LARGE: 'ファイルが大きすぎます。',
    NOT_BACKUP: 'Akari のバックアップのファイルではありません。',
    BAD_PASSWORD: 'マスターパスワードが違います。',
    NEWER: '新しい版の Akari で書き出されたバックアップです。Akari Desktop を更新してください。',
    CONFLICT: '保管庫はもうあります。',
    SAVE_FAILED: '保存できませんでした（{why}）。',
    status: '保管庫の状態を確かめられませんでした。',
    skipped: '読めない添付が {n} 個あったので、保存しませんでした。',
    lockReset: '自動ロック「しない」は引き継がず、15 分にしました。設定で変えられます。',
    settingsFail: '設定は引き継げませんでした。',
    readFail: 'ファイルを読めませんでした。',
    caps: 'Caps Lock がオンです',
  },
  en: {
    sub: 'Start from an Akari backup',
    file: 'Backup file',
    fileNote: 'Choose the .json file you saved with Backup in Akari. It is stored on this PC as it is.',
    pick: 'Choose a file…',
    fileSub: '.json · A backup saved from Akari',
    pw: 'Master password of that backup',
    go: 'Start',
    cancel: 'Cancel (create a new vault)',
    checking: 'Checking',
    check: 'Check the file and password',
    save: 'Save',
    unlock: 'Open',
    noFile: 'Choose a file.',
    noPw: 'Enter the master password.',
    TOO_LARGE: 'The file is too large.',
    NOT_BACKUP: 'This is not an Akari backup file.',
    BAD_PASSWORD: 'Wrong master password.',
    NEWER: 'This backup was written by a newer version of Akari. Update Akari Desktop.',
    CONFLICT: 'A vault already exists.',
    SAVE_FAILED: 'Could not save ({why}).',
    status: 'Could not check the vault.',
    skipped: '{n} attachments could not be read and were not saved.',
    lockReset: 'Auto-lock "Never" was not carried over; it is now 15 minutes. You can change it in Settings.',
    settingsFail: 'The settings could not be carried over.',
    readFail: 'Could not read the file.',
    caps: 'Caps Lock is on',
  },
};

const $ = (id) => document.getElementById(id);
let text = TEXT.ja;
const say = (key, vars = {}) => String(text[key] ?? key).replace(/\{(\w+)\}/g, (m, k) => (k in vars ? String(vars[k]) : m));

let running = false;
let checked = false;

const els = {
  form: $('restoreForm'),
  file: $('restoreFile'),
  drop: $('fileDrop'),
  name: $('fileName'),
  pw: $('restorePw'),
  go: $('restoreGo'),
  cancel: $('restoreCancel'),
  status: $('restoreStatus'),
  caps: $('restoreCaps'),
  log: $('restoreLog'),
};

function setStatus(msg, err = false) {
  els.status.textContent = msg || '';
  els.status.classList.toggle('err', !!err && !!msg);
}

function setInputs(on) {
  els.file.disabled = !on;
  els.pw.disabled = !on;
  els.go.disabled = !on;
}

/** Shows the chosen file's name in the slot, or the prompt when there is none. */
function showFile() {
  const file = els.file.files?.[0];
  els.name.textContent = file ? file.name : say('pick');
  els.drop.classList.toggle('has-file', !!file);
}

// The same arrow as Akari's import sheet.
function upIcon() {
  const svg = svgEl('svg', { width: 18, height: 18, viewBox: '0 0 24 24', 'aria-hidden': 'true' });
  svg.append(svgEl('path', { d: 'M12 16V4M7 9l5-5 5 5' }), svgEl('path', { d: 'M4 15v3a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2v-3' }));
  return svg;
}

const toPopup = () => location.replace(POPUP);

async function vaultExists() {
  const res = await chrome.runtime.sendMessage({ type: MSG.VAULT_STATUS });
  if (!res?.ok) throw new Error('status');
  return res.data?.initialized === true;
}

async function applyLanguage() {
  let pref = 'auto';
  try {
    const res = await chrome.runtime.sendMessage({ type: MSG.SETTINGS_GET });
    if (res?.ok && typeof res.data?.language === 'string') pref = res.data.language;
  } catch { }
  const lang = resolveLocale(pref);
  text = TEXT[lang] ?? TEXT.ja;
  document.documentElement.lang = lang;
  $('restoreSub').textContent = say('sub');
  $('fileLabel').textContent = say('file');
  $('fileNote').textContent = say('fileNote');
  $('fileSub').textContent = say('fileSub');
  showFile();
  $('pwLabel').textContent = say('pw');
  clear(els.go);
  els.go.append(say('go'), h('span', { 'aria-hidden': 'true' }, '⏎'));
  els.cancel.textContent = say('cancel');
}

/** Checks for a vault each time the page is shown (also from the back/forward cache). */
async function onShow() {
  checked = false;
  setInputs(false);
  setStatus(say('checking'));
  try {
    if (await vaultExists()) {
      toPopup();
      return;
    }
  } catch {
    setStatus(say('status'), true);
    return;
  }
  checked = true;
  setStatus('');
  if (!running) setInputs(true);
}

async function readFile(file) {
  // A UTF-8 character is at most 4 bytes; stop huge files before reading them.
  if (file.size > MAX_BACKUP_CHARS * 4) return null;
  try {
    return await file.text();
  } catch {
    return undefined;
  }
}

async function onSubmit(e) {
  e.preventDefault();
  if (running || !checked) return;
  const file = els.file.files?.[0];
  if (!file) { setStatus(say('noFile'), true); return; }
  if (!els.pw.value) { setStatus(say('noPw'), true); return; }

  running = true;
  setBusy(els.go, true);
  els.file.disabled = true;
  els.pw.disabled = true;
  setStatus('');
  clear(els.log);
  const steps = { check: logLine('run', say('check')), save: logLine('run', say('save')), unlock: logLine('run', say('unlock')) };
  let current = null;
  const onStep = (name) => {
    if (current) current.set('ok', say(current.key));
    current = steps[name];
    current.key = name;
    els.log.append(current);
  };

  let password = els.pw.value;
  els.pw.value = '';
  try {
    const content = await readFile(file);
    if (content === null) throw Object.assign(new Error(), { code: 'TOO_LARGE' });
    if (content === undefined) throw Object.assign(new Error(), { code: 'READ' });
    const { skipped, settingsApplied, lockReset } = await restore({ text: content, password }, {
      adopt: migrateAdopt,
      send: (m) => chrome.runtime.sendMessage(m),
      onStep,
    });
    password = '';
    if (current) current.set('ok', say(current.key));
    const notes = [];
    if (skipped > 0) notes.push(say('skipped', { n: skipped }));
    if (settingsApplied === false) notes.push(say('settingsFail'));
    if (lockReset) notes.push(say('lockReset'));
    if (notes.length) {
      setStatus(notes.join(' '), skipped > 0 || settingsApplied === false);
      setTimeout(toPopup, NOTICE_MS);
    } else {
      toPopup();
    }
  } catch (err) {
    password = '';
    if (current) current.set('err', say(current.key));
    const code = err?.code;
    const msg = code === 'READ' ? say('readFail') : code === 'SAVE_FAILED' ? say('SAVE_FAILED', { why: err.message }) : say(code in text ? code : 'NOT_BACKUP');
    // Retry only after checking again: a previous attempt (or another path)
    // may have created the vault already.
    let exists;
    try {
      exists = await vaultExists();
    } catch {
      // Cannot tell whether a vault exists now: no retry (UI-SHARING.md §9.2,
      // rule 4). Opening the page again checks once more.
      checked = false;
      running = false;
      setBusy(els.go, false);
      setInputs(false);
      setStatus(`${msg} ${say('status')}`, true);
      return;
    }
    if (exists) { toPopup(); return; }
    setStatus(msg, true);
    running = false;
    setBusy(els.go, false);
    setInputs(true);
    els.pw.focus();
  }
}

function onCaps(e) {
  const on = typeof e.getModifierState === 'function' && e.getModifierState('CapsLock');
  els.caps.textContent = on ? say('caps') : '';
}

$('fileIco').append(upIcon());
els.file.addEventListener('change', showFile);
els.form.addEventListener('submit', onSubmit);
els.cancel.addEventListener('click', () => { if (!running) toPopup(); });
els.pw.addEventListener('keydown', onCaps);
els.pw.addEventListener('keyup', onCaps);
document.addEventListener('keydown', (e) => {
  if (e.key === 'Escape' && !running) toPopup();
});
window.addEventListener('pageshow', () => { onShow(); });

await applyLanguage();
$('app').dataset.phase = 'restore';
if (document.readyState === 'complete') onShow();
