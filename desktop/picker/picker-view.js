/*
 * Akari Desktop: draws the candidate window with Akari's page menu
 * (docs/APP-FILL.md §9, docs/UI-SHARING.md §9.2).
 *
 * Everything on screen is `__akariMenuView.render(...)` from the pinned
 * Akari: the upper part, the search field, the rows, the note, the key hints
 * and the close button, with Akari's own 500 ms guard on clicks and Enter.
 * This file only turns the view from Rust into that call, passes keys on,
 * and tells Rust what was chosen. It adds no CSS. Like the extension's
 * placeMenu(), it sets the menu's place and width (inline), and nothing else.
 *
 * What cannot be done with the pinned menu yet, and is therefore left out:
 * the "link this app" checkbox and Shift+Enter (copy the user name).
 *
 * The quick search (kind `search`) is the same window with a list for
 * copying only: Enter copies the password (or the code), Shift+Enter the
 * user name, with the menu's own `enterLabel` / `altLabel` and row `alt`.
 */
(() => {
  'use strict';

  const picker = globalThis.__akariPicker;
  const words = globalThis.__akariPickerText;
  const { makeHost } = globalThis.__akariShadowUi;
  // The label Akari's menu puts next to the Enter key; in the copy hint it
  // is shown as "copy" through the menu's own `t` hook.
  const ENTER_LABEL = '入力';
  // The widest the extension makes the menu (placeMenu in autofill.js); the
  // window is this wide too (WIDTH in src-tauri/src/picker.rs).
  const MENU_MAX_WIDTH = 360;

  let host = null;
  let root = null;
  let menu = null;
  let sizes = null;
  let current = null;
  let drawn = '';
  let query = '';
  let busy = false;
  /** A line that replaces the usual note until the next view (a copy that worked, a refusal). */
  let flash = null;

  const lang = () => (globalThis.__akariI18n.lang() === 'en' ? 'en' : 'ja');
  const listed = (view) => view.kind === 'fill' || view.kind === 'copy' || view.kind === 'search';
  const copies = (view) => view.kind === 'copy' || view.kind === 'search';
  const COPIED = { password: 'copiedPassword', username: 'copiedUsername', totp: 'copiedCode' };

  function close() {
    picker.invoke('appfill_cancel', { ticket: current?.ticket ?? null }).catch(() => {});
  }

  /** Scrolls the highlighted row into view (the menu itself does not). */
  function showHighlighted() {
    const row = root && root.querySelector('.row.hi');
    if (row) row.scrollIntoView({ block: 'nearest' });
  }

  /**
   * Puts the menu in the window's corner, as wide as the window. The menu is
   * `position: fixed` with no width of its own: the extension always sets one,
   * and without it the menu grows with its longest line (the app's path, the
   * key hints) past the window, which cuts off its right side.
   */
  function fit(node) {
    node.style.left = '0px';
    node.style.top = '0px';
    node.style.width = `${Math.min(MENU_MAX_WIDTH, innerWidth)}px`;
  }

  /**
   * The header and the footer work like a title bar: pressing there and
   * dragging moves the window. Rust starts the move only while the mouse
   * button is really down.
   */
  function startDrag(e) {
    if (e.button !== 0 || !e.isTrusted) return;
    const target = e.target;
    if (!(target instanceof Element) || !target.closest('.app-head, .foot') || target.closest('button, input, .row')) return;
    picker.invoke('appfill_drag').catch(() => {});
  }

  /** Tells Rust how big the menu is, so the window can be clipped to it. */
  function watchSize(node) {
    if (sizes) sizes.disconnect();
    let last = '';
    const report = () => {
      // Layout sizes: not changed by the menu's opening animation.
      const width = node.offsetLeft + node.offsetWidth;
      const height = node.offsetTop + node.offsetHeight;
      if (width < 1 || height < 1 || `${width}x${height}` === last) return;
      last = `${width}x${height}`;
      picker.invoke('appfill_layout', { width, height }).catch(() => {});
    };
    sizes = new ResizeObserver(report);
    sizes.observe(node);
    report();
  }

  function rowsFor(view) {
    if (busy || !listed(view)) return [];
    return words.rows(lang(), view, query).map((row) => ({
      ...row,
      choose: () => choose(view, row, row.copy),
      alt: row.alt ? () => choose(view, row, row.alt) : undefined,
    }));
  }

  const noteFor = (view) => flash ?? words.note(lang(), view, query);

  function refresh() {
    if (menu && current) menu.setRows(rowsFor(current), noteFor(current));
  }

  function draw(view) {
    const l = lang();
    current = view;
    busy = false;
    flash = null;
    if (menu) menu.destroy();
    if (!host) ({ host, root } = makeHost());
    const searching = view.kind === 'search';
    menu = globalThis.__akariMenuView.render({
      root,
      rows: rowsFor(view),
      note: noteFor(view),
      onClose: close,
      getHost: () => host,
      t: (text, params) => (view.kind === 'copy' && text === ENTER_LABEL ? words.say(l, 'copy') : globalThis.__akariI18n.t(text, params)),
      header: words.header(l, view),
      search: listed(view)
        ? { placeholder: words.say(l, searching ? 'searchPlaceholder' : 'search'), value: query, onInput: (value) => { query = value; flash = null; refresh(); } }
        : null,
      enterLabel: searching ? words.say(l, 'copy') : null,
      altLabel: searching ? words.say(l, 'altUsername') : null,
    });
    fit(menu.menu);
    watchSize(menu.menu);
    menu.menu.addEventListener('mousedown', startDrag);
    if (menu.input) menu.input.focus();
  }

  /** `field`: what the quick search copies (password, username, totp); the copy hint always copies the password or the code. */
  async function choose(view, row, field) {
    if (busy || view !== current || !view.ticket) return;
    const l = lang();
    const copying = copies(view);
    busy = true;
    // LINK: when Akari's menu has the "link this app" checkbox, its state is
    // sent with these two commands (see LINK_THIS_APP in src-tauri/src/appfill.rs).
    try {
      if (copying) {
        const what = row.kind === 'totp' ? 'totp' : (view.kind === 'search' && field === 'username' ? 'username' : 'password');
        await picker.invoke('appfill_copy', { ticket: view.ticket, itemId: row.id, field: what });
        if (view !== current) return;
        // The list stays: the ticket allows more copies until the window closes.
        flash = words.say(l, COPIED[what]);
      } else {
        flash = words.say(l, 'filling');
        refresh();
        await picker.invoke('appfill_choose', { ticket: view.ticket, itemId: row.id, kind: row.kind });
        // The result arrives as a new view; until then "filling" stays.
        return;
      }
    } catch (e) {
      if (view !== current) return;
      // Too early: Rust's own half second was not over. The list comes back as it was.
      flash = e?.code === 'TOO_EARLY' ? null : words.refusedText(l, e?.code, e?.message, copying);
    }
    busy = false;
    refresh();
  }

  async function sync() {
    let view;
    try {
      view = await picker.view();
    } catch {
      return;
    }
    if (!view) return;
    const key = JSON.stringify(view);
    if (key === drawn) return;
    drawn = key;
    draw(view);
  }

  document.addEventListener('keydown', (e) => {
    if (menu && menu.key(e)) {
      e.preventDefault();
      // Akari's menu moves the highlight without scrolling (its rows are one
      // site's logins). Here the list can be the whole vault: Enter must
      // never choose a row the user cannot see.
      if (e.key === 'ArrowDown' || e.key === 'ArrowUp') showHighlighted();
    }
  });
  // Typing goes to the search field whenever the window is in front.
  window.addEventListener('focus', () => {
    if (menu && menu.input) menu.input.focus();
  });

  // After i18n-page.js has taken the language and the theme from the same promise.
  picker.language.then(async () => {
    const view = await picker.first;
    drawn = JSON.stringify(view);
    draw(view);
    picker.onPing(sync);
    // A change between the first view and the subscription to pings.
    sync();
  }).catch((e) => console.error('[akari-picker] could not draw', e?.code || e?.message));
})();
