// Akari Desktop may use only what Akari lists as public in vendor/akari/api/public-api.json
// (docs/architecture/API-CONTRACTS.md in both repositories). This test reads every import of Akari's
// source and every Akari global in desktop/, and fails on anything the contract does not list. Akari's own
// tests/unit/public-api.test.js checks the other half: that everything listed exists.

import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync, readdirSync, existsSync } from 'node:fs';
import { dirname, join, resolve, relative, sep } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = resolve(dirname(fileURLToPath(import.meta.url)), '..', '..');
const contractFile = join(root, 'vendor', 'akari', 'api', 'public-api.json');

function jsFiles(dir) {
  const out = [];
  for (const e of readdirSync(dir, { withFileTypes: true })) {
    const p = join(dir, e.name);
    if (e.isDirectory()) out.push(...jsFiles(p));
    else if (e.name.endsWith('.js') || e.name.endsWith('.mjs')) out.push(p);
  }
  return out;
}

/** Static imports, re-exports and literal dynamic imports of Akari in desktop/. */
export function akariImports(text) {
  const out = [];
  const re = /\b(?:import|export)\s*(?:(\()\s*|([^'";()]*?)\s*\bfrom\s*)?['"`](?:\.\.\/)+src\/([^'"`]+)['"`]/g;
  for (const m of text.matchAll(re)) {
    const clause = (m[2] || '').trim();
    const names = [];
    if (/^[\w$]/.test(clause)) names.push('default');
    if (m[1] || /(?:^|,)\s*\*/.test(clause)) names.push('*');
    const braces = /\{([\s\S]*)\}/.exec(clause);
    if (braces) for (const part of braces[1].split(',')) { const n = part.trim().split(/\s+as\s+/)[0]; if (n) names.push(n); }
    out.push({ module: m[3], names, sideEffect: !m[1] && clause === '' });
  }
  return out;
}

const desktopFiles = jsFiles(join(root, 'desktop'));

test('the pinned Akari has a public API contract', () => {
  assert.ok(existsSync(contractFile), 'vendor/akari/api/public-api.json is missing: pin an Akari that publishes its contract');
});

test('desktop/ imports only Akari modules and names the contract lists', { skip: !existsSync(contractFile) }, () => {
  const api = JSON.parse(readFileSync(contractFile, 'utf8'));
  const outside = [];
  for (const file of desktopFiles) {
    const rel = relative(root, file).split(sep).join('/');
    for (const imp of akariImports(readFileSync(file, 'utf8'))) {
      const listed = api.modules[imp.module];
      if (imp.sideEffect) {
        if (!api.sideEffectImports?.[imp.module]) outside.push(`${rel}: import '${imp.module}' (side effect) is not in the contract`);
        continue;
      }
      if (!listed) { outside.push(`${rel}: ${imp.module} is not a public module`); continue; }
      for (const n of imp.names) if (n === '*' || !listed.includes(n)) outside.push(`${rel}: ${imp.module} ${n} is not public`);
    }
  }
  assert.deepEqual(outside, []);
});

test('desktop/ reads only the Akari globals the contract lists', { skip: !existsSync(contractFile) }, () => {
  const api = JSON.parse(readFileSync(contractFile, 'utf8'));
  const provided = api.globals.provided;
  const own = new Set(['__akariPicker', '__akariPickerText', '__akariDesktopShim', ...Object.keys(api.globals.consumed)]);
  const outside = [];
  for (const file of desktopFiles) {
    const rel = relative(root, file).split(sep).join('/');
    const text = readFileSync(file, 'utf8');
    for (const m of text.matchAll(/__akari[A-Za-z0-9]+/g)) {
      if (own.has(m[0])) continue;
      if (!provided[m[0]]) outside.push(`${rel}: ${m[0]} is not a public global`);
    }
    for (const m of text.matchAll(/(__akari[A-Za-z0-9]+)\.([A-Za-z]+)/g)) {
      if (provided[m[1]] && !provided[m[1]].includes(m[2])) outside.push(`${rel}: ${m[1]}.${m[2]} is not public`);
    }
    for (const m of text.matchAll(/const \{ ([^}]+) \} = globalThis\.(__akari[A-Za-z0-9]+)/g)) {
      for (const n of m[1].split(',').map((x) => x.trim())) if (provided[m[2]] && !provided[m[2]].includes(n)) outside.push(`${rel}: ${m[2]}.${n} is not public`);
    }
  }
  assert.deepEqual([...new Set(outside)], []);
});

test('the menu options the picker passes are public render options', { skip: !existsSync(contractFile) }, () => {
  const api = JSON.parse(readFileSync(contractFile, 'utf8'));
  const text = readFileSync(join(root, 'desktop', 'picker', 'picker-view.js'), 'utf8');
  const call = /__akariMenuView\.render\(\{([\s\S]*?)\n\s*\}\);/.exec(text);
  assert.ok(call, 'picker-view.js calls __akariMenuView.render({...})');
  const keys = [...call[1].matchAll(/^\s{6}(\w+)(?=[:,])/gm)].map((m) => m[1]);
  assert.ok(keys.length >= 5, `found render options: ${keys}`);
  assert.deepEqual(keys.filter((k) => !api.menuView.renderOptions.includes(k)), []);
  const used = [...text.matchAll(/\bmenu\??\.(\w+)/g)].map((m) => m[1]);
  assert.ok(used.includes('key'), 'picker routes keyboard events through menu.key');
  assert.deepEqual([...new Set(used.filter((k) => !api.menuView.returns.includes(k)))], []);
  const enter = /const ENTER_LABEL = '([^']+)'/.exec(text)?.[1];
  assert.equal(enter, api.menuView.defaultEnterLabel, 'ENTER_LABEL is the menu\'s default Enter label');
});

test('the shim provides every storage method the contract names', { skip: !existsSync(contractFile) }, () => {
  const api = JSON.parse(readFileSync(contractFile, 'utf8'));
  const shim = readFileSync(join(root, 'desktop', 'shim', 'chrome.js'), 'utf8');
  for (const m of api.storageAreaMethods) assert.match(shim, new RegExp(`\\b${m}\\b`), `storage.${m}`);
  assert.equal(/const KEEP_KEY = '([^']+)'/.exec(shim)?.[1], api.storageKeys.KEEP_KEY);
});

test('akariImports reads named, renamed, namespace and side-effect imports', () => {
  const got = akariImports("import { a, b as c } from '../../src/x.js';\nimport '../../src/y.js';\nimport * as z from '../src/z.js';\n");
  assert.deepEqual(got, [
    { module: 'x.js', names: ['a', 'b'], sideEffect: false },
    { module: 'y.js', names: [], sideEffect: true },
    { module: 'z.js', names: ['*'], sideEffect: false },
  ]);
});

test('akariImports covers defaults, dynamic imports and re-exports', () => {
  const got = akariImports(`
    import d, { a as alias } from '../src/x.js';
    import('./own.js');
    import('../src/private.js');
    export { x as y } from '../../src/m.js';
    export * from '../src/n.js';
    import z from '../src/default.js';
    export * as stuff from '../src/other.js';
  `);
  assert.deepEqual(got, [
    { module: 'x.js', names: ['default', 'a'], sideEffect: false },
    { module: 'private.js', names: ['*'], sideEffect: false },
    { module: 'm.js', names: ['x'], sideEffect: false },
    { module: 'n.js', names: ['*'], sideEffect: false },
    { module: 'default.js', names: ['default'], sideEffect: false },
    { module: 'other.js', names: ['*'], sideEffect: false },
  ]);
});
