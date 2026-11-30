// The candidate window for filling another app (desktop/picker, desktop/shim/picker.js):
// its wording for everything Rust can report, how a view becomes rows, and
// the shim that stands in for the two chrome.* calls of Akari's i18n-page.js.
// The scripts are classic scripts; they run here in a vm context without a DOM.

import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import vm from 'node:vm';

const root = resolve(dirname(fileURLToPath(import.meta.url)), '..', '..');
const read = (...p) => readFileSync(join(root, ...p), 'utf8');

function loadText() {
  const context = vm.createContext({});
  vm.runInContext(read('desktop', 'picker', 'picker-text.js'), context);
  return context.__akariPickerText;
}
const words = loadText();
const plain = (v) => JSON.parse(JSON.stringify(v));

/** The string codes of a `match self { X::A => "CODE", ... }` in a Rust file. */
function rustCodes(file, type) {
  return [...read(file).matchAll(new RegExp(`${type}::\\w+ => "([A-Z][A-Z_]*)"`, 'g'))].map((m) => m[1]);
}

/** The variants of a Rust enum, in kebab-case (serde `rename_all = "kebab-case"`). */
function rustKebab(file, name) {
  const body = new RegExp(`pub enum ${name} \\{([^}]*)\\}`).exec(read(file))?.[1] ?? '';
  return [...body.matchAll(/^\s*([A-Z]\w*)\s*(?:\{[^}]*\})?,/gm)].map((m) => m[1].replace(/[A-Z]/g, (c, i) => (i ? '-' : '') + c.toLowerCase()));
}

test('every reason and every detail the crate can report has Japanese and English wording', () => {
  const reasons = rustCodes('crates/akari-appfill/src/reason.rs', 'Reason');
  const details = rustCodes('crates/akari-appfill/src/reason.rs', 'Detail');
  assert.equal(reasons.length, 21, 'the reasons of reason.rs');
  assert.ok(details.length >= 50, `the details of reason.rs (${details.length})`);
  for (const lang of ['ja', 'en']) {
    assert.deepEqual(Object.keys(words.REASON[lang]).sort(), [...reasons].sort(), `${lang}: one text per reason, none left over`);
    assert.deepEqual(Object.keys(words.DETAIL[lang]).sort(), [...details].sort(), `${lang}: one text per detail, none left over`);
    for (const table of [words.REASON[lang], words.DETAIL[lang], words.TEXT[lang]]) {
      for (const [key, value] of Object.entries(table)) assert.ok(typeof value === 'string' && value.trim(), `${lang} ${key}`);
    }
  }
  assert.deepEqual(Object.keys(words.TEXT.ja).sort(), Object.keys(words.TEXT.en).sort());
  // The Japanese of APP-FILL.md §6.7, word for word.
  assert.equal(words.REASON.ja.BROWSER, 'ブラウザには入力しません。ブラウザでは拡張機能の Akari を使ってください');
  assert.equal(words.REASON.ja.NOT_FIELD, '入力欄にカーソルを置いてから、ショートカットを押してください');
  assert.equal(words.REASON.ja.LOCKED, 'Akari がロックされたため取り消しました');
});

test('every warning and every fill result has wording', () => {
  const warnings = rustKebab('crates/akari-appfill/src/signer.rs', 'WarningCode');
  const results = rustKebab('crates/akari-appfill/src/engine.rs', 'FillSummary');
  assert.deepEqual(warnings, ['unsigned', 'signature-invalid', 'signature-unknown', 'signer-changed', 'signature-lost', 'previously-unsigned']);
  assert.deepEqual(results, ['username-and-password', 'username-then-repeat', 'username-only', 'password-only', 'code', 'username-unverified', 'failed']);
  for (const lang of ['ja', 'en']) {
    assert.deepEqual(Object.keys(words.WARNING[lang]).sort(), [...warnings].sort(), lang);
    assert.deepEqual(Object.keys(words.ROW_WARNING[lang]).sort(), [...warnings].sort(), lang);
    assert.deepEqual(Object.keys(words.RESULT[lang]).sort(), [...results].sort(), lang);
  }
  assert.equal(words.RESULT.ja['username-and-password'], 'ユーザー名とパスワードを入れました');
  assert.equal(words.RESULT.ja.code, '認証コードを入れました');
});

test('a reason is followed by what tripped it', () => {
  assert.equal(words.reasonText('ja', 'NOT_FIELD', 'NOT_EDIT'), '入力欄にカーソルを置いてから、ショートカットを押してください。フォーカスのある部品は入力欄ではありません');
  assert.equal(words.reasonText('en', 'NO_WINDOW', 'NO_FOREGROUND'), 'The window to fill was not found. There was no window in front');
  assert.equal(words.reasonText('ja', 'LOCKED', ''), 'Akari がロックされたため取り消しました');
  assert.equal(words.reasonText('en', 'LOCKED', null), 'Cancelled because Akari was locked');
  // A Store app stops as web content; the detail says what was seen.
  assert.match(words.reasonText('ja', 'WEB_CONTENT', 'ELEMENT_OTHER_PROCESS'), /ストアアプリ/);
  // A code this build does not know still gives a sentence, never "undefined".
  assert.equal(words.reasonText('ja', 'SOMETHING_NEW', 'ALSO_NEW'), words.REASON.ja.UNSUPPORTED);
});

const row = (over) => ({ id: 'x', title: 'Example', username: 'alice', host: 'example.com', hue: 55, hasPassword: true, hasTotp: false, match: null, titleHit: false, warning: null, previousSigner: null, ...over });
const view = (over) => ({
  ticket: 'a'.repeat(32), kind: 'fill', reason: null, detail: null, ui: { language: 'ja', theme: 'dark' },
  app: { name: 'Example App', path: 'C:\\Program Files\\Example\\example.exe', signer: 'Example Corp', signature: 'ok', warnings: [], previousSigner: null },
  field: 'username', passwordFieldFound: true, linkable: true, linked: 1, rows: [], result: null, ...over,
});

test('login rows come first, then one code row per login with an authenticator', () => {
  const v = view({ rows: [row({ id: 'a', title: 'alpha', hasTotp: true }), row({ id: 'b', title: 'Beta', username: 'bob', warning: 'signer-changed' })] });
  assert.deepEqual(plain(words.rows('ja', v, '')), [
    { id: 'a', glyph: 'A', hue: 55, title: 'alpha', kind: 'login', sub: 'alice' },
    { id: 'b', glyph: 'B', hue: 55, title: 'Beta', kind: 'login', sub: '署名者が違います · bob' },
    { id: 'a', glyph: 'A', hue: 55, title: 'alpha', kind: 'totp', sub: '認証コード · alice' },
  ]);
  assert.equal(words.rows('en', v, '')[2].sub, 'Verification code · alice');
  assert.equal(words.rows('en', v, '')[1].sub, 'signer differs · bob');
  // Each row is the menu's own shape plus what to ask Rust for; nothing secret.
  for (const r of words.rows('ja', v, '')) assert.deepEqual(Object.keys(r).sort(), ['glyph', 'hue', 'id', 'kind', 'sub', 'title']);
});

test('rows that would put nothing into the focused field are not listed', () => {
  const rows = [
    row({ id: 'pw', title: 'Has password' }),
    row({ id: 'user', title: 'User only', hasPassword: false }),
    row({ id: 'totp', title: 'Code only', username: '', hasPassword: false, hasTotp: true }),
  ];
  const kinds = (v) => Array.from(words.rows('ja', v, ''), (r) => `${r.id}:${r.kind}`);
  assert.deepEqual(kinds(view({ rows })), ['pw:login', 'user:login', 'totp:totp'], 'a user name field takes a user name or a password');
  assert.deepEqual(kinds(view({ rows, field: 'password', passwordFieldFound: false })), ['pw:login', 'totp:totp'], 'a password field needs a password');
  assert.deepEqual(kinds(view({ rows, kind: 'copy', field: null })), ['pw:login', 'totp:totp'], 'Enter copies the password, so there must be one');
  assert.deepEqual(kinds(view({ rows, kind: 'info' })), [], 'a notice has no rows');
  assert.deepEqual(kinds(view({ rows, kind: 'result' })), []);
});

test('the search field narrows the rows by title, user name and host', () => {
  const v = view({ rows: [row({ id: 'a', title: 'Mail' }), row({ id: 'b', title: 'Bank', username: 'Bob' }), row({ id: 'c', title: 'Wiki', host: 'wiki.EXAMPLE.org' })] });
  const ids = (q) => Array.from(words.rows('ja', v, q), (r) => r.id);
  assert.deepEqual(ids(''), ['a', 'b', 'c']);
  assert.deepEqual(ids('  '), ['a', 'b', 'c']);
  assert.deepEqual(ids('MAIL'), ['a']);
  assert.deepEqual(ids('bob'), ['b']);
  assert.deepEqual(ids('example.org'), ['c']);
  assert.deepEqual(ids('nothing'), []);
  assert.equal(words.note('ja', v, 'nothing'), '見つかりませんでした');
});

test('the quick search lists every login with what Enter and Shift+Enter copy', () => {
  const rows = [
    row({ id: 'a', title: 'alpha', hasTotp: true }),
    row({ id: 'u', title: 'User only', hasPassword: false, host: '' }),
    row({ id: 'p', title: 'Password only', username: '' }),
    row({ id: 'c', title: 'Code only', username: '', hasPassword: false, hasTotp: true, host: '' }),
  ];
  const v = view({ kind: 'search', app: null, field: null, passwordFieldFound: false, linkable: false, linked: 0, rows });
  assert.deepEqual(plain(words.rows('ja', v, '')), [
    { id: 'a', glyph: 'A', hue: 55, title: 'alpha', kind: 'login', sub: 'alice · example.com', copy: 'password', alt: 'username' },
    { id: 'u', glyph: 'U', hue: 55, title: 'User only', kind: 'login', sub: 'alice', copy: 'username', alt: null },
    { id: 'p', glyph: 'P', hue: 55, title: 'Password only', kind: 'login', sub: 'example.com', copy: 'password', alt: null },
    { id: 'a', glyph: 'A', hue: 55, title: 'alpha', kind: 'totp', sub: '認証コード · alice', copy: 'totp', alt: null },
    { id: 'c', glyph: 'C', hue: 55, title: 'Code only', kind: 'totp', sub: '認証コード', copy: 'totp', alt: null },
  ]);
  // Narrowed like any list; the header is only the window's name; nothing to explain above the rows.
  assert.deepEqual(Array.from(words.rows('ja', v, 'password'), (r) => r.id), ['p']);
  assert.equal(words.note('ja', v, ''), null);
  assert.equal(words.note('ja', v, 'zzz'), '見つかりませんでした');
  assert.equal(words.note('en', view({ kind: 'search', app: null, rows: [] }), ''), 'There are no logins');
  assert.deepEqual(plain(words.header('ja', v)), { name: 'Akari で検索', path: '', signer: '', field: null, warnings: [] });
  assert.equal(words.header('en', v).name, 'Search Akari');
  // A notice or a result never has rows, whatever the window was opened for.
  assert.deepEqual(plain(words.rows('ja', { ...v, kind: 'info' }, '')), []);
});

test('the note says what the list is, why nothing is filled, or what was filled', () => {
  const rows = [row({ id: 'a' })];
  assert.equal(words.note('ja', view({ rows, linked: 1 }), ''), null, 'linked logins: nothing to add');
  assert.equal(words.note('ja', view({ rows, linked: 0 }), ''), 'このアプリに紐付いたログインはありません。全体から探せます');
  assert.equal(words.note('en', view({ rows: [] }), ''), 'There are no logins');
  assert.equal(
    words.note('ja', view({ kind: 'copy', reason: 'ELEVATED', detail: 'TOKEN_ELEVATED', field: null, rows }), ''),
    '管理者として動いているアプリには入力できません。管理者として実行されています。行を選ぶと、パスワード（認証コードの行ではコード）をコピーします。',
  );
  assert.equal(words.note('en', view({ kind: 'info', ticket: null, reason: 'BROWSER', detail: '' }), ''), 'Akari does not fill browsers. Use the Akari extension in the browser');
  assert.equal(words.note('ja', view({ kind: 'result', ticket: null, result: 'password-only' }), ''), 'パスワードを入れました');
  assert.equal(
    words.note('ja', view({ kind: 'result', ticket: null, result: 'failed', reason: 'TARGET_CHANGED', detail: 'FOCUS_DIFFERS' }), ''),
    '入力できませんでした。入力先が変わったため、入力しませんでした。もう一度ショートカットを押してください。カーソルが別の欄に移りました',
  );
  assert.equal(words.note('en', view({ kind: 'result', ticket: null, result: 'failed', reason: 'LOCKED', detail: '' }), ''), 'Could not fill it in. Cancelled because Akari was locked');
  assert.equal(words.refusedText('en', 'INVALID_TICKET', 'WRONG_STATE', false), 'Could not fill it in. These suggestions can no longer be used. Press the shortcut again. They were already used or cancelled');
  assert.equal(words.refusedText('ja', 'CLIPBOARD', 'could not write the clipboard', true), 'コピーできませんでした', 'an unknown code shows no raw text');
});

test('the upper part shows the app, its signer, the warnings and the field', () => {
  assert.deepEqual(plain(words.header('ja', view())), {
    name: 'Example App', path: 'C:\\Program Files\\Example\\example.exe', signer: '署名者: Example Corp',
    field: '入力先: ユーザー名の欄（パスワードの欄も見つかりました）', warnings: [],
  });
  assert.equal(words.header('ja', view({ passwordFieldFound: false })).field, '入力先: ユーザー名の欄（パスワードの欄は決まりませんでした）');
  assert.equal(words.header('en', view({ field: 'password' })).field, 'Target: the password field');
  assert.equal(words.header('ja', view({ kind: 'copy', field: null })).field, null);
  assert.equal(words.header('ja', view({ kind: 'result' })).field, null, 'the result line says what was entered');

  const changed = view({ app: { ...view().app, warnings: ['signer-changed'], previousSigner: 'Old Corp' } });
  assert.deepEqual(plain(words.header('ja', changed).warnings), ['署名者が前回と違います（前回: Old Corp、今回: Example Corp）']);
  const lost = view({ app: { ...view().app, signer: null, signature: 'none', warnings: ['unsigned', 'signature-lost'], previousSigner: 'Old Corp' } });
  assert.equal(words.header('ja', lost).signer, '署名なし');
  assert.deepEqual(plain(words.header('ja', lost).warnings), ['このアプリには署名がありません', '前回は署名がありました（Old Corp）。今回はありません']);
  assert.equal(words.header('en', view({ app: { ...view().app, signer: null, signature: 'invalid' } })).signer, 'The signature is not valid');
  assert.equal(words.header('en', view({ app: { ...view().app, signer: null, signature: 'unknown' } })).signer, 'The signature could not be checked');
  assert.equal(words.header('ja', view({ app: null })), null, 'an app that was not identified has no upper part');
});

// ---- the window's files ---------------------------------------------------

test('picker.html loads its shim, then Akari\'s three scripts unchanged, and no stylesheet', () => {
  const html = read('desktop', 'picker', 'picker.html');
  const scripts = [...html.matchAll(/<script src="([^"]+)"><\/script>/g)].map((m) => m[1]);
  assert.deepEqual(scripts, [
    '../shim/picker.js',
    '../../src/content/i18n-page.js',
    '../../src/content/shadow-ui.js',
    '../../src/content/menu-view.js',
    'picker-text.js',
    'picker-view.js',
  ]);
  assert.ok(!/<link\b|<style\b|\bstyle=/.test(html.replace(/<!--[\s\S]*?-->/g, '')), 'no CSS of its own');
  assert.ok(!/<script(?![^>]*\bsrc=)/.test(html), 'no inline script');
  // Not the main window's shim, and no vault service.
  for (const file of ['desktop/shim/picker.js', 'desktop/picker/picker-view.js', 'desktop/picker/picker-text.js']) {
    const src = read(file);
    assert.ok(!/vault-service|services\.js|chrome\.js|storage_get|session_get|clipboard_copy/.test(src), `${file} stays away from the vault`);
  }
  const used = [...read('desktop', 'shim', 'picker.js').matchAll(/call\('(\w+)'|invoke\('(\w+)'/g)].map((m) => m[1] || m[2])
    .concat([...read('desktop', 'picker', 'picker-view.js').matchAll(/invoke\('(\w+)'/g)].map((m) => m[1]));
  assert.deepEqual([...new Set(used)].sort(), ['appfill_cancel', 'appfill_choose', 'appfill_copy', 'appfill_drag', 'appfill_layout', 'appfill_subscribe', 'appfill_view']);
});

test('the menu gets the window\'s width and corner, and the top and bottom bands move the window', () => {
  // Without a width, Akari's fixed-position menu grows with its longest line (a long path in
  // the header) past the 360-pixel window, which cuts off its right side.
  const src = read('desktop', 'picker', 'picker-view.js');
  assert.match(src, /function fit\(node\) \{[\s\S]*?node\.style\.left = '0px';[\s\S]*?node\.style\.top = '0px';[\s\S]*?node\.style\.width = `\$\{Math\.min\(MENU_MAX_WIDTH, innerWidth\)\}px`;/);
  assert.match(src, /const MENU_MAX_WIDTH = 360;/);
  assert.match(read('src-tauri', 'src', 'picker.rs'), /pub const WIDTH: f64 = 360\.0;/, 'the window is as wide as the widest menu');
  assert.match(src, /fit\(menu\.menu\);\s*watchSize\(menu\.menu\);/, 'the width is set before the size is reported');
  // Dragging: only a real press of the main button, only on the header or the footer, never on a button, a row or the search field.
  const drag = /function startDrag\(e\) \{([\s\S]*?)\n  \}/.exec(src)?.[1] ?? '';
  assert.match(drag, /e\.button !== 0 \|\| !e\.isTrusted/);
  assert.match(drag, /closest\('\.app-head, \.foot'\)/);
  assert.match(drag, /closest\('button, input, \.row'\)/);
  assert.match(drag, /invoke\('appfill_drag'\)/);
  assert.match(src, /menu\.menu\.addEventListener\('mousedown', startDrag\)/);
});

test('moving the highlight with the arrow keys keeps it in view', () => {
  // Akari's menu only toggles .hi (its rows are one site's logins); the picker can list the
  // whole vault, so Enter must never choose a row scrolled out of sight. Checked in headless
  // Chromium: after 25 presses of ArrowDown in 40 rows the row is hidden without this.
  const src = read('desktop', 'picker', 'picker-view.js');
  const handler = /document\.addEventListener\('keydown', \(e\) => \{([\s\S]*?)\r?\n  \}\);/.exec(src)?.[1] ?? '';
  assert.match(handler, /ArrowDown[\s\S]*ArrowUp[\s\S]*showHighlighted\(\)/);
  assert.match(src, /querySelector\('\.row\.hi'\)[\s\S]*scrollIntoView\(\{ block: 'nearest' \}\)/);
  assert.ok(!read('vendor', 'akari', 'extension', 'src', 'content', 'menu-view.js').includes('scrollIntoView'),
    'if Akari\'s menu starts scrolling by itself, this can go');
});

test('the pinned menu is called with the options it has, and "link this app" is not offered', () => {
  const src = read('desktop', 'picker', 'picker-view.js');
  const call = /__akariMenuView\.render\(\{([\s\S]*?)\n    \}\);/.exec(src)?.[1] ?? '';
  const options = [...call.matchAll(/^\s{6}(\w+)[,:]/gm)].map((m) => m[1]);
  assert.deepEqual(options.sort(), ['altLabel', 'enterLabel', 'getHost', 'header', 'note', 'onClose', 'root', 'rows', 'search', 't']);
  // The two labels the quick search sets, and the row's `alt` for Shift+Enter, are the pinned menu's own.
  const menuView = read('vendor', 'akari', 'extension', 'src', 'content', 'menu-view.js');
  assert.match(menuView, /enterLabel = null, altLabel = null/);
  assert.match(menuView, /alt: typeof it\.alt === 'function' \? it\.alt : null/);
  assert.ok(!/\blink\s*:/.test(src), 'no link argument is sent yet');
  assert.match(read('src-tauri', 'src', 'appfill.rs'), /const LINK_THIS_APP: bool = false;/);
  // The Enter hint is relabelled through the menu's own `t`; the label it maps must exist in the menu.
  const label = /const ENTER_LABEL = '([^']+)'/.exec(src)?.[1];
  assert.ok(read('vendor', 'akari', 'extension', 'src', 'content', 'menu-view.js').includes(`t('${label}')`), 'menu-view.js still labels Enter with this text');
});

test('the shim answers settings/language from the view Rust hands out, and nothing else', async () => {
  const dist = join(root, 'dist');
  const calls = [];
  const callbacks = new Map();
  let nextCallback = 1;
  let ping = null;
  let views = [null, null, { kind: 'info', ticket: null, ui: { language: 'en', theme: 'light' } }];
  const context = vm.createContext({
    console, setTimeout, clearTimeout, URL, Promise,
    navigator: { language: 'ja-JP' },
    location: { href: 'https://tauri.localhost/desktop/picker/picker.html' },
    document: { currentScript: { src: pathToFileURL(join(dist, 'desktop', 'shim', 'picker.js')).href } },
  });
  // core.js is loaded by the main context's loader and reads the main global.
  globalThis.window = globalThis;
  globalThis.__TAURI_INTERNALS__ = {
    transformCallback(cb) { const id = nextCallback++; callbacks.set(id, cb); return id; },
    unregisterCallback(id) { callbacks.delete(id); },
    async invoke(cmd, args) {
      calls.push(cmd);
      if (cmd === 'appfill_subscribe') {
        let index = 0;
        ping = () => callbacks.get(args.channel.id)({ index: index++, message: { type: 'view' } });
        return null;
      }
      if (cmd === 'appfill_view') return views.length > 1 ? views.shift() : views[0];
      throw Object.assign(new Error('not allowed from this window'), { code: 'FORBIDDEN' });
    },
  };
  vm.runInContext(readFileSync(join(dist, 'desktop', 'shim', 'picker.js'), 'utf8'), context, {
    filename: join(dist, 'desktop', 'shim', 'picker.js'),
    importModuleDynamically: vm.constants.USE_MAIN_CONTEXT_DEFAULT_LOADER,
  });
  const picker = context.__akariPicker;
  assert.deepEqual(Object.keys(context.chrome).sort(), ['i18n', 'runtime']);
  assert.equal(context.chrome.i18n.getUILanguage(), 'ja-JP');
  // Akari's own script asks once, at load, like it does in a web page.
  vm.runInContext(read('vendor', 'akari', 'extension', 'src', 'content', 'i18n-page.js'), context);
  assert.equal(context.__akariI18n.lang(), 'ja', 'until the view is there: the browser language');

  // The window is on screen before Rust knows what to show: null, then a ping.
  for (let i = 0; i < 100 && !ping; i++) await new Promise((r) => setTimeout(r, 5));
  ping();
  const first = await picker.first;
  assert.equal(first.kind, 'info');
  assert.deepEqual(plain(await picker.language), { ok: true, data: { language: 'en', theme: 'light' } });
  assert.equal(context.__akariI18n.lang(), 'en', 'the language of the view');
  assert.equal(context.__akariI18n.theme(), 'light', 'and its theme');
  assert.equal(context.__akariI18n.t('閉じる'), 'Close');
  assert.equal(calls[0], 'appfill_subscribe', 'subscribed before the first look, so no change is missed');

  await assert.rejects(context.chrome.runtime.sendMessage({ type: 'vault/getAll' }), /Not available/);
  await assert.rejects(context.chrome.runtime.sendMessage({ type: 'vault/unlock', masterPassword: 'x' }), /Not available/);
  await assert.rejects(picker.invoke('storage_get', { keys: ['akari.vault'] }), (e) => e.code === 'FORBIDDEN');
  let pinged = 0;
  picker.onPing(() => { pinged++; });
  ping();
  assert.equal(pinged, 1);
  views = [{ kind: 'result' }];
  assert.equal((await picker.view()).kind, 'result');
});
