import { test } from 'node:test';
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { readFileSync, readdirSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { CSS_LINE, SHIM_LINE, gitBlobId, injectPopupHtml } from '../../scripts/build-frontend.mjs';
import { rmSync, writeFileSync } from 'node:fs';

const root = resolve(dirname(fileURLToPath(import.meta.url)), '..', '..');

const HTML = [
  '<!DOCTYPE html>', '<html lang="ja">', '<head>', '<meta charset="utf-8">', '<title>Akari</title>',
  '<script src="../shared/theme.js"></script>', '<link rel="stylesheet" href="popup.css">',
  '<script type="module" src="popup.js"></script>', '</head>', '<body></body>', '</html>', '',
];

test('the shim goes right before theme.js and desktop.css right before </head>', () => {
  const out = injectPopupHtml(HTML.join('\n')).split('\n');
  assert.equal(out.indexOf(SHIM_LINE), out.indexOf('<script src="../shared/theme.js"></script>') - 1);
  assert.equal(out.indexOf(CSS_LINE), out.indexOf('</head>') - 1);
  assert.equal(out.length, HTML.length + 2);
  assert.ok(out.indexOf(SHIM_LINE) > out.indexOf('<meta charset="utf-8">'));
  assert.ok(out.indexOf(SHIM_LINE) < out.indexOf('<script type="module" src="popup.js"></script>'), 'before every Akari script');
});

test('CRLF line endings are kept', () => {
  const out = injectPopupHtml(HTML.join('\r\n'));
  assert.ok(out.includes(`\r\n${SHIM_LINE}\r\n`));
  assert.ok(!/[^\r]\n/.test(out));
});

test('a missing or repeated marker stops the build', () => {
  assert.throws(() => injectPopupHtml(HTML.filter((l) => !l.includes('theme.js')).join('\n')), /found 0/);
  const twice = [...HTML];
  twice.splice(6, 0, '<script src="../shared/theme.js"></script>');
  assert.throws(() => injectPopupHtml(twice.join('\n')), /found 2/);
});

test('the build copies Akari unchanged and only adds the two lines to popup.html', () => {
  execFileSync(process.execPath, [join(root, 'scripts', 'build-frontend.mjs'), '--allow-dirty'], { stdio: 'pipe' });
  const original = readFileSync(join(root, 'vendor', 'akari', 'extension', 'src', 'popup', 'popup.html'), 'utf8');
  const built = readFileSync(join(root, 'dist', 'src', 'popup', 'popup.html'), 'utf8');
  assert.equal(built, injectPopupHtml(original));
  assert.ok(readdirSync(join(root, 'dist', 'vendor', 'tauri-api')).includes('core.js'));
});

test('gitBlobId matches what git records for a file', () => {
  const rel = 'extension/manifest.json';
  const recorded = execFileSync('git', ['-C', join(root, 'vendor', 'akari'), 'ls-files', '-s', rel], { encoding: 'utf8' }).split(/\s+/)[1];
  assert.equal(gitBlobId(readFileSync(join(root, 'vendor', 'akari', rel))), recorded);
});

test('a release build refuses untracked files in desktop/', () => {
  const probe = join(root, 'desktop', '__untracked-probe.html');
  writeFileSync(probe, '<!doctype html>');
  try {
    let out = '';
    try {
      execFileSync(process.execPath, [join(root, 'scripts', 'build-frontend.mjs')], { stdio: 'pipe', encoding: 'utf8' });
    } catch (e) {
      out = String(e.stderr);
    }
    assert.match(out, /__untracked-probe\.html/, 'the strict build names the stray file and stops');
  } finally {
    rmSync(probe, { force: true });
    execFileSync(process.execPath, [join(root, 'scripts', 'build-frontend.mjs'), '--allow-dirty'], { stdio: 'pipe' });
  }
});

test('services.js loads only the services that work on the desktop', () => {
  const shimDir = join(root, 'desktop', 'shim');
  const imports = readdirSync(shimDir)
    .filter((f) => f.endsWith('.js'))
    .flatMap((f) => [...readFileSync(join(shimDir, f), 'utf8').matchAll(/^import\b[^'"]*['"]([^'"]+)['"]/gm)].map((m) => m[1]));
  for (const forbidden of ['sw.js', 'autofill-service.js', 'passkey-service.js', 'background/clipboard.js', 'badge.js', 'offscreen']) {
    assert.ok(!imports.some((p) => p.endsWith(forbidden) || p.includes(`/${forbidden}`)), `must not import ${forbidden}`);
  }
  assert.ok(imports.includes('../../src/background/vault-service.js'));
});

test('desktop JavaScript does not use innerHTML or inline styles', () => {
  const dir = join(root, 'desktop');
  const walk = (d) => readdirSync(d, { withFileTypes: true }).flatMap((e) => (e.isDirectory() ? walk(join(d, e.name)) : [join(d, e.name)]));
  // One exception: the candidate window gives Akari's menu its place and
  // width, as the extension's placeMenu() does (the menu has no width of its
  // own). Only those three properties, only in fit().
  const fit = /\n  function fit\(node\) \{\r?\n((?:    node\.style\.\w+ = [^\n]+\r?\n)+)  \}/;
  let excepted = 0;
  for (const file of walk(dir).filter((f) => f.endsWith('.js'))) {
    let src = readFileSync(file, 'utf8');
    assert.ok(!/\.innerHTML\s*=|insertAdjacentHTML|outerHTML\s*=/.test(src), `${file} writes HTML`);
    if (file === join(dir, 'picker', 'picker-view.js')) {
      const body = fit.exec(src)?.[1] ?? '';
      assert.deepEqual([...body.matchAll(/node\.style\.(\w+)/g)].map((m) => m[1]), ['left', 'top', 'width'], 'fit() sets the place and the width only');
      src = src.replace(fit, '');
      excepted += 1;
    }
    assert.ok(!/\.style\.|style\s*:/.test(src), `${file} sets inline styles`);
  }
  assert.equal(excepted, 1);
});
