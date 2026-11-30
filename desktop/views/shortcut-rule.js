// Akari Desktop: which keys may be the shortcut for filling another app
// (docs/APP-FILL.md §12.1, §12.4). The same rule as `is_valid_shortcut` in
// crates/akari-store/src/desktop.rs, which is the one that decides; this copy
// lets the settings page say "not allowed" before asking Rust. A test runs
// the same list of keys through both.

export const DEFAULT_SHORTCUT = 'Ctrl+Shift+F9';
/** The quick search's key when `searchShortcut` is null (DEFAULT_SEARCH_SHORTCUT in desktop.rs). */
export const DEFAULT_SEARCH_SHORTCUT = 'Ctrl+Shift+F8';

const SHAPE = /^(Ctrl\+)?(Shift\+)?(Alt\+)?([A-Z0-9]|F[1-9][0-9]?)$/;

export function isValidShortcut(text) {
  if (typeof text !== 'string' || text.length > 32) return false;
  const m = SHAPE.exec(text);
  if (!m) return false;
  const [ctrl, shift, alt, key] = [!!m[1], !!m[2], !!m[3], m[4]];
  if (!ctrl && !alt) return false;
  if (key.length === 1) {
    // A letter or a digit: Shift plus exactly one of Ctrl and Alt. One
    // modifier alone is copy, paste, a tab or a menu; Ctrl+Alt is AltGr.
    if (!shift || ctrl === alt) return false;
    // The extension's own shortcut.
    return !(ctrl && key === 'L');
  }
  const n = Number(key.slice(1));
  // F12 is reserved for debuggers.
  if (!((n >= 1 && n <= 11) || (n >= 13 && n <= 24))) return false;
  // Alt+F4 closes windows, Ctrl+F4 closes documents (with or without Shift).
  return !(n === 4 && !(ctrl && alt));
}

/**
 * The shortcut a key press stands for, in the spelling desktop.json uses, or
 * null when the key is not one that can be chosen. Goes by the physical key
 * (`code`), so the keyboard layout does not matter.
 */
export function shortcutFromEvent(e) {
  if (!e || e.metaKey) return null;
  const code = String(e.code || '');
  const key = /^Key([A-Z])$/.exec(code)?.[1] ?? /^Digit([0-9])$/.exec(code)?.[1] ?? /^(F[1-9][0-9]?)$/.exec(code)?.[1];
  if (!key) return null;
  return `${e.ctrlKey ? 'Ctrl+' : ''}${e.shiftKey ? 'Shift+' : ''}${e.altKey ? 'Alt+' : ''}${key}`;
}
