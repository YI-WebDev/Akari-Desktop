// desktop/desktop.css may only lay out the window (docs/UI-SHARING.md §7.1).
// The checker uses allowlists, so anything it does not know (a named color,
// a new property, var(), a font) fails.

import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = resolve(dirname(fileURLToPath(import.meta.url)), '..', '..');
const popupDir = join(root, 'vendor', 'akari', 'extension', 'src', 'popup');

const PROPERTIES = new Set([
  'width', 'height', 'min-width', 'min-height', 'max-width', 'max-height',
  'grid-template-columns', 'grid-template-rows', 'grid-column', 'grid-row',
  'align-items', 'align-self', 'justify-content', 'justify-items', 'justify-self',
  'flex', 'flex-grow', 'flex-shrink', 'flex-basis',
  'top', 'right', 'bottom', 'left', 'inset',
  'overflow', 'overflow-x', 'overflow-y',
]);
const KEYWORDS = new Set([
  'auto', 'none', 'min-content', 'max-content', 'fit-content', 'stretch', 'center', 'start', 'end',
  'flex-start', 'flex-end', 'space-between', 'space-around', 'space-evenly', 'baseline', 'normal',
  'hidden', 'visible', 'scroll', 'clip', 'span', 'auto-fill', 'auto-fit',
]);
const FUNCTIONS = new Set(['calc', 'clamp', 'min', 'max', 'minmax', 'repeat']);
const UNITS = new Set(['px', '%', 'fr', 'vw', 'vh', '']);

/** Returns a list of problems. Empty means the stylesheet follows the rules. */
export function lintDesktopCss(css, knownNames = null) {
  const problems = [];
  const text = css.replace(/\/\*[\s\S]*?\*\//g, ' ');
  if (/!important/i.test(text)) problems.push('!important is not allowed');

  // Flatten one level of @media; reject every other at-rule.
  const blocks = [];
  let rest = text;
  const media = /@media\s*([^{]+)\{((?:[^{}]*\{[^{}]*\})*[^{}]*)\}/g;
  rest = rest.replace(media, (_, cond, body) => {
    if (!/^\s*(\(\s*(min|max)-(width|height)\s*:\s*\d+(\.\d+)?px\s*\)\s*(and\s*)?)+$/i.test(cond)) {
      problems.push(`@media condition not allowed: ${cond.trim()}`);
    }
    blocks.push(body);
    return ' ';
  });
  if (/@/.test(rest)) problems.push('at-rules other than width/height @media are not allowed');
  blocks.push(rest);

  for (const block of blocks) {
    for (const m of block.matchAll(/([^{}]+)\{([^{}]*)\}/g)) {
      const selector = m[1].trim();
      if (/:root|data-theme/i.test(selector)) problems.push(`selector not allowed: ${selector}`);
      if (knownNames) {
        for (const name of selector.match(/[.#][A-Za-z_][\w-]*/g) || []) {
          if (!knownNames.has(name)) problems.push(`selector ${name} does not exist in Akari's popup`);
        }
      }
      for (const decl of m[2].split(';').map((d) => d.trim()).filter(Boolean)) {
        const i = decl.indexOf(':');
        const prop = decl.slice(0, i).trim().toLowerCase();
        const value = decl.slice(i + 1).trim();
        if (prop.startsWith('--')) { problems.push(`custom property defined: ${prop}`); continue; }
        if (!PROPERTIES.has(prop)) { problems.push(`property not allowed: ${prop}`); continue; }
        if (/#[0-9a-f]{3,8}\b/i.test(value)) problems.push(`color literal in ${prop}`);
        for (const fn of value.matchAll(/([a-z-]+)\(/gi)) {
          if (!FUNCTIONS.has(fn[1].toLowerCase())) problems.push(`function not allowed in ${prop}: ${fn[1]}()`);
        }
        const tokens = value.replace(/[(),*/+]/g, ' ').split(/\s+/).filter(Boolean);
        for (const tok of tokens) {
          if (tok === '-') continue;
          const num = /^-?\d*\.?\d+([a-z%]*)$/i.exec(tok);
          if (num) {
            if (!UNITS.has(num[1].toLowerCase())) problems.push(`unit not allowed in ${prop}: ${tok}`);
          } else if (!KEYWORDS.has(tok.toLowerCase()) && !FUNCTIONS.has(tok.toLowerCase())) {
            problems.push(`value not allowed in ${prop}: ${tok}`);
          }
        }
      }
    }
  }
  return problems;
}

function akariNames() {
  const names = new Set();
  for (const file of ['popup.css', 'extra-fields.css', 'attachments.css']) {
    const css = readFileSync(join(popupDir, file), 'utf8').replace(/\/\*[\s\S]*?\*\//g, ' ');
    for (const n of css.match(/[.#][A-Za-z_][\w-]*/g) || []) names.add(n);
  }
  const html = readFileSync(join(popupDir, 'popup.html'), 'utf8');
  for (const m of html.matchAll(/\bclass="([^"]+)"/g)) for (const c of m[1].split(/\s+/)) names.add(`.${c}`);
  for (const m of html.matchAll(/\bid="([^"]+)"/g)) names.add(`#${m[1]}`);
  return names;
}

test('desktop/desktop.css follows the layout-only rules', () => {
  const css = readFileSync(join(root, 'desktop', 'desktop.css'), 'utf8');
  assert.deepEqual(lintDesktopCss(css, akariNames()), []);
});

test('the checker catches what the rules forbid', () => {
  const bad = {
    'token redefinition': ':root { --bg: 1px; }',
    'custom property': '.app { --x: 1px; }',
    'hex color': '.app { width: #fff; }',
    'named color': '.app { width: red; }',
    'color function': '.app { width: rgb(1, 2, 3); }',
    'font-family': '.app { font-family: serif; }',
    'font shorthand': '.app { font: 12px serif; }',
    'color property': '.app { color: inherit; }',
    'background': '.app { background: none; }',
    'padding': '.app { padding: 0; }',
    'margin': '.app { margin: auto; }',
    'gap': '.app { gap: 4px; }',
    'border-radius': '.app { border-radius: 4px; }',
    'box-shadow': '.app { box-shadow: none; }',
    'display': '.app { display: none; }',
    'var()': '.app { width: var(--w); }',
    'important': '.app { width: 1px !important; }',
    'font-face': '@font-face { font-family: x; }',
    'import': '@import "x.css";',
    'theme media': '@media (prefers-color-scheme: light) { .app { width: 1px; } }',
    'theme selector': '[data-theme="light"] .app { width: 1px; }',
    'em unit': '.app { width: 2em; }',
  };
  for (const [what, css] of Object.entries(bad)) {
    assert.notDeepEqual(lintDesktopCss(css), [], what);
  }
  assert.deepEqual(lintDesktopCss('@media (min-width: 900px) { .app { width: calc(100% - 10px); } }'), []);
});

test('the checker reports selectors that no longer exist in Akari', () => {
  assert.notDeepEqual(lintDesktopCss('.no-such-class { width: 1px; }', akariNames()), []);
});
