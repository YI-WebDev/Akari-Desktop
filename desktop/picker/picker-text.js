/*
 * Akari Desktop: the wording of the candidate window and how a view from Rust
 * becomes rows (docs/APP-FILL.md §6.7, §7.3, §7.5, §9.3, §9.4, §10.6, §11),
 * and of the quick search, which is the same window (kind `search`).
 *
 * A classic script with no DOM and no IPC in it, so the tests can run it in
 * Node. Japanese and English for every reason code and every detail code of
 * crates/akari-appfill/src/reason.rs (a test compares the lists).
 */
(() => {
  'use strict';

  const TEXT = {
    ja: {
      search: '検索',
      copy: 'コピー',
      totp: '認証コード',
      filling: '入力しています…',
      noLinked: 'このアプリに紐付いたログインはありません。全体から探せます',
      noLogins: 'ログインがありません',
      noMatch: '見つかりませんでした',
      copyHint: '行を選ぶと、パスワード（認証コードの行ではコード）をコピーします',
      copiedPassword: 'パスワードをコピーしました。入力先に貼り付けてください',
      copiedCode: '認証コードをコピーしました。入力先に貼り付けてください',
      copyFailed: 'コピーできませんでした',
      searchTitle: 'Akari で検索',
      searchPlaceholder: 'タイトル・ユーザー名・サイトで検索',
      altUsername: 'ユーザー名',
      copiedUsername: 'ユーザー名をコピーしました。入力先に貼り付けてください',
      signer: '署名者: {name}',
      signerNone: '署名なし',
      signerInvalid: '署名が正しくありません',
      signerUnknown: '署名を確かめられませんでした',
      fieldUserFound: '入力先: ユーザー名の欄（パスワードの欄も見つかりました）',
      fieldUserOnly: '入力先: ユーザー名の欄（パスワードの欄は決まりませんでした）',
      fieldPassword: '入力先: パスワードの欄',
      previous: '前回: {name}',
    },
    en: {
      search: 'Search',
      copy: 'Copy',
      totp: 'Verification code',
      filling: 'Filling…',
      noLinked: 'No login is linked to this app. You can search all of them',
      noLogins: 'There are no logins',
      noMatch: 'Nothing found',
      copyHint: 'Choose a row to copy its password (or the code, on a code row)',
      copiedPassword: 'Password copied. Paste it into the app',
      copiedCode: 'Verification code copied. Paste it into the app',
      copyFailed: 'Could not copy',
      searchTitle: 'Search Akari',
      searchPlaceholder: 'Search by title, user name or site',
      altUsername: 'User name',
      copiedUsername: 'User name copied. Paste it into the app',
      signer: 'Signed by: {name}',
      signerNone: 'Not signed',
      signerInvalid: 'The signature is not valid',
      signerUnknown: 'The signature could not be checked',
      fieldUserFound: 'Target: the user name field (a password field was found too)',
      fieldUserOnly: 'Target: the user name field (no single password field was found)',
      fieldPassword: 'Target: the password field',
      previous: 'before: {name}',
    },
  };

  // Why nothing is filled (§6.7), plus the three codes that are not in §6.7.
  const REASON = {
    ja: {
      SELF_ELEVATED: 'Akari が管理者として動いているため、ほかのアプリには入力しません。通常の権限で起動し直してください',
      NO_WINDOW: '入力先のウィンドウが見つかりません',
      HUNG: '入力先のアプリが応答していません',
      OTHER_DESKTOP: '今はこの画面に入力できません',
      SELF: 'Akari のウィンドウには入力できません',
      OTHER_SESSION: '別のユーザーのアプリには入力できません',
      OTHER_USER: '別のユーザーのアプリには入力できません',
      ELEVATED: '管理者として動いているアプリには入力できません',
      UNVERIFIABLE: 'このアプリの権限を確かめられないため、入力しません',
      BROWSER: 'ブラウザには入力しません。ブラウザでは拡張機能の Akari を使ってください',
      WEB_CONTENT: 'アプリの中のウェブページには入力しません。ブラウザなら Akari の拡張機能を使ってください',
      NOT_FIELD: '入力欄にカーソルを置いてから、ショートカットを押してください',
      READ_ONLY: 'この欄には入力できません（無効か、読み取り専用です）',
      UNSUPPORTED: 'このアプリには入力できません',
      TARGET_CHANGED: '入力先が変わったため、入力しませんでした。もう一度ショートカットを押してください',
      FOREGROUND_FAILED: '元のウィンドウに戻せませんでした。もう一度ショートカットを押してください',
      EXPIRED: '時間が経ったため取り消しました。もう一度ショートカットを押してください',
      LOCKED: 'Akari がロックされたため取り消しました',
      INVALID_TICKET: 'この候補はもう使えません。もう一度ショートカットを押してください',
      TOO_EARLY: '表示した直後の操作は受け付けません。少し待ってから選んでください',
      RELAY_FAILED: 'Akari の保管庫から答えが返りませんでした。もう一度ショートカットを押してください',
    },
    en: {
      SELF_ELEVATED: 'Akari is running as administrator, so it does not fill other apps. Start it again with normal rights',
      NO_WINDOW: 'The window to fill was not found',
      HUNG: 'The app is not responding',
      OTHER_DESKTOP: 'This screen cannot be filled right now',
      SELF: 'Akari does not fill its own windows',
      OTHER_SESSION: 'Apps of another user cannot be filled',
      OTHER_USER: 'Apps of another user cannot be filled',
      ELEVATED: 'Apps running as administrator cannot be filled',
      UNVERIFIABLE: "This app's rights could not be checked, so nothing is filled",
      BROWSER: 'Akari does not fill browsers. Use the Akari extension in the browser',
      WEB_CONTENT: 'Akari does not fill web pages inside apps. In a browser, use the Akari extension',
      NOT_FIELD: 'Put the cursor in an input field, then press the shortcut',
      READ_ONLY: 'This field cannot be filled (it is disabled or read-only)',
      UNSUPPORTED: 'This app cannot be filled',
      TARGET_CHANGED: 'The target changed, so nothing was filled. Press the shortcut again',
      FOREGROUND_FAILED: 'The window could not be brought back. Press the shortcut again',
      EXPIRED: 'Cancelled because too much time passed. Press the shortcut again',
      LOCKED: 'Cancelled because Akari was locked',
      INVALID_TICKET: 'These suggestions can no longer be used. Press the shortcut again',
      TOO_EARLY: 'Choices right after the list appears are ignored. Wait a moment, then choose',
      RELAY_FAILED: 'The Akari vault did not answer. Press the shortcut again',
    },
  };

  // What exactly tripped the reason. Added after the reason's sentence.
  const DETAIL = {
    ja: {
      NO_FOREGROUND: '前面のウィンドウがありませんでした',
      WINDOW_GONE: 'ウィンドウが閉じられました',
      WINDOW_HIDDEN: 'ウィンドウが表示されていません',
      DESKTOP_UNKNOWN: '入力を受ける画面を確かめられませんでした',
      DESKTOP_NOT_DEFAULT: '確認画面やロック画面が出ています',
      OWN_PROCESS: 'Akari 自身の権限を読み取れませんでした',
      SESSION_UNKNOWN: 'アプリのセッションを確かめられませんでした',
      OPEN_PROCESS: 'アプリのプロセスを開けませんでした',
      TOKEN: 'アプリの権限を読み取れませんでした',
      IMAGE: '実行ファイルの場所を読み取れませんでした',
      PROCESS_TIMEOUT: '権限の確認に時間がかかりすぎました',
      HIGHER_INTEGRITY: 'Akari より高い権限で動いています',
      TOKEN_ELEVATED: '管理者として実行されています',
      UI_ACCESS: 'ほかのアプリを操作する特別な権限で動いています',
      HUNG_WINDOW: 'ウィンドウが反応していません',
      UIA_TIMEOUT: '入力欄の確認に時間がかかりすぎました',
      ELEMENT_OTHER_PROCESS: '入力欄を、アプリ本体とは別のプロセスが描いています（ストアアプリや、埋め込みのウェブページなど）',
      DOCUMENT_SCHEME: '入力欄が、アプリに同梱されていないページの中にあります',
      DOCUMENT_UNREADABLE: '入力欄のあるページの出どころを確かめられませんでした',
      ANCESTORS_TOO_DEEP: '入力欄の位置をたどりきれませんでした',
      ROOT_WINDOW_DIFFERS: '入力欄が、前面のウィンドウの外にあります',
      ROOT_WINDOW_UNKNOWN: '入力欄がどのウィンドウのものか分かりませんでした',
      NO_VALUE_PATTERN: 'この入力欄は、値を直接入れる方法に対応していません',
      UIA_FAILED: 'アプリが入力欄の情報を返しませんでした',
      NO_FOCUS: 'フォーカスのある部品がありません',
      NOT_EDIT: 'フォーカスのある部品は入力欄ではありません',
      DISABLED: '欄が無効になっています',
      READ_ONLY_VALUE: '欄が読み取り専用です',
      OFFSCREEN: '欄が画面に出ていません',
      FOREGROUND_DIFFERS: '別のウィンドウが前面に出ました',
      OWNER_DIFFERS: 'ウィンドウの持ち主が変わりました',
      PROCESS_DIFFERS: 'アプリが起動し直されました',
      EXE_DIFFERS: '実行ファイルが変わりました',
      CLASS_DIFFERS: 'ウィンドウの種類が変わりました',
      FOCUS_DIFFERS: 'カーソルが別の欄に移りました',
      FIELD_STATE: '欄が入力できない状態になりました',
      MINIMIZED: 'ウィンドウが最小化されています',
      NOT_RESTORED: 'Windows が前面への切り替えを受け付けませんでした',
      UNKNOWN_TICKET: '新しい候補に置き換わったか、取り消されています',
      WRONG_WINDOW: 'このウィンドウからは操作できません',
      WRONG_MODE: 'コピー用の候補では入力できません',
      WRONG_STATE: 'すでに使ったか、取り消されています',
      UNKNOWN_ITEM: '一覧に無いログインです',
      PICKER_NOT_FOREGROUND: '候補のウィンドウが前面にありません',
      VISIBLE_TOO_SHORT: '前面に出てから 0.5 秒たっていません',
      CHOOSE_LIMIT: '選ぶまでの時間（30 秒）を過ぎました',
      UNLOCK_LIMIT: 'ロックの解除を待つ時間（90 秒）を過ぎました',
      TOTAL_LIMIT: 'ショートカットから 120 秒を過ぎました',
      RELAY_TIMEOUT: '時間内に答えがありませんでした',
      RELAY_ERROR: '保管庫がエラーを返しました',
      RELAY_SHAPE: '保管庫の答えが、頼んだ形ではありませんでした',
    },
    en: {
      NO_FOREGROUND: 'There was no window in front',
      WINDOW_GONE: 'The window was closed',
      WINDOW_HIDDEN: 'The window is not shown',
      DESKTOP_UNKNOWN: 'The screen that receives input could not be checked',
      DESKTOP_NOT_DEFAULT: 'A confirmation or lock screen is showing',
      OWN_PROCESS: "Akari's own rights could not be read",
      SESSION_UNKNOWN: "The app's session could not be checked",
      OPEN_PROCESS: "The app's process could not be opened",
      TOKEN: "The app's rights could not be read",
      IMAGE: 'The location of the program file could not be read',
      PROCESS_TIMEOUT: 'Checking the rights took too long',
      HIGHER_INTEGRITY: 'It runs with higher rights than Akari',
      TOKEN_ELEVATED: 'It was started as administrator',
      UI_ACCESS: 'It runs with the special right to control other apps',
      HUNG_WINDOW: 'The window does not react',
      UIA_TIMEOUT: 'Checking the field took too long',
      ELEMENT_OTHER_PROCESS: 'The field is drawn by another process than the app itself (a Store app, or an embedded web page)',
      DOCUMENT_SCHEME: 'The field is in a page that is not part of the app',
      DOCUMENT_UNREADABLE: "The origin of the field's page could not be checked",
      ANCESTORS_TOO_DEEP: "The field's place in the window could not be followed",
      ROOT_WINDOW_DIFFERS: 'The field is outside the window in front',
      ROOT_WINDOW_UNKNOWN: 'It is not clear which window the field belongs to',
      NO_VALUE_PATTERN: 'This field does not accept a value set directly',
      UIA_FAILED: 'The app did not return information about the field',
      NO_FOCUS: 'Nothing has the focus',
      NOT_EDIT: 'What has the focus is not an input field',
      DISABLED: 'The field is disabled',
      READ_ONLY_VALUE: 'The field is read-only',
      OFFSCREEN: 'The field is not on screen',
      FOREGROUND_DIFFERS: 'Another window came to the front',
      OWNER_DIFFERS: 'The window changed owner',
      PROCESS_DIFFERS: 'The app was restarted',
      EXE_DIFFERS: 'The program file changed',
      CLASS_DIFFERS: 'The kind of window changed',
      FOCUS_DIFFERS: 'The cursor moved to another field',
      FIELD_STATE: 'The field can no longer be filled',
      MINIMIZED: 'The window is minimized',
      NOT_RESTORED: 'Windows did not let the window come to the front',
      UNKNOWN_TICKET: 'They were replaced by newer ones or cancelled',
      WRONG_WINDOW: 'This window may not do that',
      WRONG_MODE: 'Suggestions for copying cannot be used to fill',
      WRONG_STATE: 'They were already used or cancelled',
      UNKNOWN_ITEM: 'That login is not in the list',
      PICKER_NOT_FOREGROUND: 'The suggestions window is not in front',
      VISIBLE_TOO_SHORT: 'It has been in front for less than half a second',
      CHOOSE_LIMIT: 'The time to choose (30 seconds) is over',
      UNLOCK_LIMIT: 'The time to unlock (90 seconds) is over',
      TOTAL_LIMIT: 'More than 120 seconds passed since the shortcut',
      RELAY_TIMEOUT: 'No answer came in time',
      RELAY_ERROR: 'The vault returned an error',
      RELAY_SHAPE: 'The vault did not answer in the expected form',
    },
  };

  // §7.3, §7.5: about the app (header) and, shorter, about one row.
  const WARNING = {
    ja: {
      unsigned: 'このアプリには署名がありません',
      'signature-invalid': '署名が正しくありません',
      'signature-unknown': '署名を確かめられませんでした',
      'signer-changed': '署名者が前回と違います（前回: {previous}、今回: {current}）',
      'signature-lost': '前回は署名がありました（{previous}）。今回はありません',
      'previously-unsigned': '前回は署名がありませんでした（今回: {current}）',
    },
    en: {
      unsigned: 'This app is not signed',
      'signature-invalid': 'The signature is not valid',
      'signature-unknown': 'The signature could not be checked',
      'signer-changed': 'The signer differs from last time (before: {previous}, now: {current})',
      'signature-lost': 'It was signed last time ({previous}). Now it is not',
      'previously-unsigned': 'It was not signed last time (now: {current})',
    },
  };

  const ROW_WARNING = {
    ja: {
      unsigned: '署名なし',
      'signature-invalid': '署名が正しくない',
      'signature-unknown': '署名を確かめられない',
      'signer-changed': '署名者が違います',
      'signature-lost': '署名が無くなりました',
      'previously-unsigned': '前回は署名なし',
    },
    en: {
      unsigned: 'not signed',
      'signature-invalid': 'signature not valid',
      'signature-unknown': 'signature not checked',
      'signer-changed': 'signer differs',
      'signature-lost': 'signature gone',
      'previously-unsigned': 'was not signed',
    },
  };

  // §10.6, by the summary Rust reports.
  const RESULT = {
    ja: {
      'username-and-password': 'ユーザー名とパスワードを入れました',
      'username-then-repeat': 'ユーザー名を入れました。パスワードの欄にカーソルを置いて、もう一度ショートカットを押してください',
      'username-only': 'ユーザー名を入れました',
      'password-only': 'パスワードを入れました',
      code: '認証コードを入れました',
      'username-unverified': 'ユーザー名を確かめられませんでした。パスワードは入れていません',
      failed: '入力できませんでした',
    },
    en: {
      'username-and-password': 'User name and password filled',
      'username-then-repeat': 'User name filled. Put the cursor in the password field and press the shortcut again',
      'username-only': 'User name filled',
      'password-only': 'Password filled',
      code: 'Verification code filled',
      'username-unverified': 'The user name could not be confirmed. The password was not filled',
      failed: 'Could not fill it in',
    },
  };

  const pick = (lang) => (lang === 'en' ? 'en' : 'ja');
  const fill = (s, vars) => String(s).replace(/\{(\w+)\}/g, (m, k) => (vars && Object.hasOwn(vars, k) ? String(vars[k]) : m));
  const say = (lang, key, vars) => fill(TEXT[pick(lang)][key] ?? key, vars);
  const stop = (lang) => (pick(lang) === 'ja' ? '。' : '. ');
  const sentence = (lang, s) => (/[。.!?…）)]$/.test(s) ? s : s + (pick(lang) === 'ja' ? '。' : '.'));

  /** The reason's sentence, then what tripped it, if that says more. */
  function reasonText(lang, reason, detail) {
    const l = pick(lang);
    const main = (reason && REASON[l][reason]) || REASON[l].UNSUPPORTED;
    const extra = detail ? DETAIL[l][detail] : '';
    if (!extra) return main;
    return main.replace(/[。.]$/, '') + stop(lang) + extra;
  }

  function warningText(lang, code, app) {
    const template = WARNING[pick(lang)][code];
    if (!template) return '';
    const none = pick(lang) === 'ja' ? '不明' : 'unknown';
    return fill(template, { previous: app?.previousSigner || none, current: app?.signer || none });
  }

  /** The upper part (§9.3), or null when the app is not known. */
  function header(lang, view) {
    // The quick search has no app: only its name, which is also where the window is dragged.
    if (view?.kind === 'search') return { name: say(lang, 'searchTitle'), path: '', signer: '', field: null, warnings: [] };
    const app = view?.app;
    if (!app) return null;
    const signer = app.signature === 'ok' && app.signer
      ? say(lang, 'signer', { name: app.signer })
      : say(lang, app.signature === 'invalid' ? 'signerInvalid' : app.signature === 'unknown' ? 'signerUnknown' : 'signerNone');
    // Which field would be filled. After a fill, the result line says what was entered.
    let field = null;
    if (view.kind === 'fill' && view.field === 'password') field = say(lang, 'fieldPassword');
    else if (view.kind === 'fill' && view.field === 'username') field = say(lang, view.passwordFieldFound ? 'fieldUserFound' : 'fieldUserOnly');
    const warnings = (Array.isArray(app.warnings) ? app.warnings : []).map((code) => warningText(lang, code, app)).filter(Boolean);
    return { name: app.name || '', path: app.path || '', signer, field, warnings };
  }

  const glyph = (title) => (Array.from(title || '?')[0] || '?').toUpperCase();

  /** Does a row match what was typed into the search field (§8.5)? */
  function matches(row, query) {
    const q = String(query || '').trim().toLowerCase();
    if (!q) return true;
    return [row.title, row.username, row.host].some((v) => String(v || '').toLowerCase().includes(q));
  }

  /**
   * Login rows, then one code row per login that has an authenticator
   * (§9.4). `kind` is what choosing the row asks Rust for. Rows that would
   * put nothing into the focused field are not listed.
   *
   * In the quick search a login row also says what Enter copies (`copy`: the
   * password, or the user name when there is none) and what Shift+Enter
   * copies (`alt`: the user name, when there is a password too).
   */
  function rows(lang, view, query) {
    if (!view || (view.kind !== 'fill' && view.kind !== 'copy' && view.kind !== 'search')) return [];
    const l = pick(lang);
    const searching = view.kind === 'search';
    const listed = (Array.isArray(view.rows) ? view.rows : []).filter((r) => matches(r, query));
    const base = (r) => ({ id: r.id, glyph: glyph(r.title), hue: r.hue, title: r.title || '' });
    const loginOk = (r) => {
      if (view.kind === 'copy' || view.field === 'password') return r.hasPassword === true;
      return r.hasPassword === true || !!r.username;
    };
    const logins = listed.filter(loginOk).map((r) => (searching
      ? {
        ...base(r),
        kind: 'login',
        sub: [r.username, r.host].filter(Boolean).join(' · '),
        copy: r.hasPassword === true ? 'password' : 'username',
        alt: r.hasPassword === true && r.username ? 'username' : null,
      }
      : {
        ...base(r),
        kind: 'login',
        sub: [r.warning ? ROW_WARNING[l][r.warning] : '', r.username].filter(Boolean).join(' · '),
      }));
    const codes = listed.filter((r) => r.hasTotp === true).map((r) => ({
      ...base(r),
      kind: 'totp',
      sub: [say(lang, 'totp'), r.username].filter(Boolean).join(' · '),
      ...(searching ? { copy: 'totp', alt: null } : {}),
    }));
    return [...logins, ...codes];
  }

  /** The line above the rows (or instead of them). */
  function note(lang, view, query) {
    if (!view) return null;
    if (view.kind === 'info') return reasonText(lang, view.reason, view.detail);
    if (view.kind === 'result') {
      const l = pick(lang);
      const what = RESULT[l][view.result] || RESULT[l].failed;
      return view.reason ? sentence(lang, what) + (l === 'ja' ? '' : ' ') + reasonText(lang, view.reason, view.detail) : what;
    }
    const shown = rows(lang, view, query);
    const all = Array.isArray(view.rows) ? view.rows : [];
    const parts = [];
    if (view.kind === 'copy') parts.push(sentence(lang, reasonText(lang, view.reason, view.detail)), sentence(lang, say(lang, 'copyHint')));
    if (!all.length) parts.push(say(lang, 'noLogins'));
    else if (!shown.length) parts.push(say(lang, 'noMatch'));
    else if (view.kind === 'fill' && !view.linked) parts.push(say(lang, 'noLinked'));
    return parts.length ? parts.join(pick(lang) === 'ja' ? '' : ' ') : null;
  }

  /** What to say when Rust refused a choice or a copy (codes from the command). */
  function refusedText(lang, code, detail, copying) {
    const known = Object.hasOwn(REASON.ja, code);
    const lead = copying ? say(lang, 'copyFailed') : RESULT[pick(lang)].failed;
    if (!known) return lead;
    return sentence(lang, lead) + (pick(lang) === 'ja' ? '' : ' ') + reasonText(lang, code, Object.hasOwn(DETAIL.ja, detail) ? detail : '');
  }

  globalThis.__akariPickerText = Object.freeze({ TEXT, REASON, DETAIL, WARNING, ROW_WARNING, RESULT, say, reasonText, header, rows, note, refusedText, matches });
})();
