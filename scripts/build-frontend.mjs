#!/usr/bin/env node
// Builds dist/ for Tauri (frontendDist) from vendor/akari without changing any Akari file.
//
//   dist/LICENSE, dist/THIRD_PARTY_NOTICES.md  <- vendor/akari/extension/ (as is)
//   dist/src/                                  <- vendor/akari/extension/src/ (byte for byte)
//   dist/desktop/                              <- desktop/
//   dist/vendor/tauri-api/                     <- @tauri-apps/api ESM files and licenses
//
// The only change is two lines added to dist/src/popup/popup.html: the shim
// <script> right before theme.js, and the desktop.css <link> right before </head>.
// See docs/UI-SHARING.md §2.3.
//
// Usage: node scripts/build-frontend.mjs [--allow-dirty]

import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { cpSync, existsSync, mkdirSync, readFileSync, readdirSync, rmSync, statSync, writeFileSync } from 'node:fs';
import { dirname, join, relative, resolve, sep } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const akari = join(root, 'vendor', 'akari');
const ext = join(akari, 'extension');
const dist = join(root, 'dist');
const tauriApi = join(root, 'node_modules', '@tauri-apps', 'api');
const allowDirty = process.argv.includes('--allow-dirty');

export const SHIM_LINE = '<script src="../../desktop/shim/chrome.js"></script>';
export const CSS_LINE = '<link rel="stylesheet" href="../../desktop/desktop.css">';
export const THEME_MARK = '<script src="../shared/theme.js"></script>';
export const HEAD_END = '</head>';

const fail = (msg) => {
  console.error(`build-frontend: ${msg}`);
  process.exit(1);
};

const git = (...args) => execFileSync('git', ['-C', akari, ...args], { encoding: 'utf8' });

/** Inserts the two lines into popup.html. Throws if a marker is not found exactly once. */
export function injectPopupHtml(html) {
  const eol = html.includes('\r\n') ? '\r\n' : '\n';
  const lines = html.split(eol);
  const at = (mark) => {
    const hits = lines.flatMap((l, i) => (l.trim() === mark ? [i] : []));
    if (hits.length !== 1) throw new Error(`expected exactly one line "${mark}" in popup.html, found ${hits.length}`);
    return hits[0];
  };
  const theme = at(THEME_MARK);
  const headEnd = at(HEAD_END);
  if (headEnd < theme) throw new Error('</head> comes before theme.js in popup.html');
  lines.splice(headEnd, 0, CSS_LINE);
  lines.splice(theme, 0, SHIM_LINE);
  return lines.join(eol);
}

function walk(dir) {
  return readdirSync(dir, { withFileTypes: true }).flatMap((d) => {
    const p = join(dir, d.name);
    return d.isDirectory() ? walk(p) : [p];
  });
}

const sha = (p) => createHash('sha256').update(readFileSync(p)).digest('hex');

function main() {
  if (!existsSync(join(ext, 'src', 'popup', 'popup.html'))) {
    fail('vendor/akari is missing. Run: git submodule update --init');
  }
  // Collect every pre-check problem before stopping, so one does not hide another.
  const pre = [];
  const status = git('status', '--porcelain');
  if (status.trim() && !allowDirty) pre.push(`vendor/akari has local changes:\n${status}Commit or discard them, or pass --allow-dirty.`);
  const head = git('rev-parse', 'HEAD').trim();
  // The submodule must be at the commit this repository pinned (the gitlink in the index).
  const pinned = (execFileSync('git', ['-C', root, 'ls-files', '-s', '--', 'vendor/akari'], { encoding: 'utf8' }).split(/\s+/)[1] || '').trim();
  if (head !== pinned) {
    const msg = `vendor/akari is at ${head.slice(0, 7)} but this repository pins ${pinned.slice(0, 7) || '(nothing)'}.`;
    if (!allowDirty) pre.push(`${msg} Run: git submodule update`);
    else console.warn(`build-frontend: warning: ${msg}`);
  }
  // Only tracked, unmodified desktop/ files go into a release build; stray files would
  // be served from the same origin as the vault (with the same IPC permissions).
  const desktopStatus = execFileSync('git', ['-C', root, 'status', '--porcelain', '--untracked-files=all', '--', 'desktop'], { encoding: 'utf8' });
  if (desktopStatus.trim() && !allowDirty) pre.push(`desktop/ has uncommitted or untracked files:\n${desktopStatus}`);
  if (pre.length) fail(pre.join('\n'));

  // Retries: OneDrive or an editor may hold a file open for a moment.
  rmSync(dist, { recursive: true, force: true, maxRetries: 10, retryDelay: 200 });
  mkdirSync(dist, { recursive: true });

  // 1. extension/src: only tracked files, byte for byte.
  const tracked = git('ls-files', '-z', '--', 'extension/src').split('\0').filter(Boolean);
  if (!tracked.length) fail('no tracked files under vendor/akari/extension/src');
  for (const rel of tracked) {
    const from = join(akari, rel);
    if (!existsSync(from)) fail(`vendor/akari/${rel} is tracked but missing from the working tree`);
    const to = join(dist, 'src', relative('extension/src', rel));
    mkdirSync(dirname(to), { recursive: true });
    cpSync(from, to);
  }
  cpSync(join(ext, 'LICENSE'), join(dist, 'LICENSE'));
  cpSync(join(ext, 'THIRD_PARTY_NOTICES.md'), join(dist, 'THIRD_PARTY_NOTICES.md'));

  // 2. desktop/: tracked files only (with --allow-dirty, also untracked ones for development).
  const desktopFiles = execFileSync('git', ['-C', root, 'ls-files', '-z', ...(allowDirty ? ['--cached', '--others', '--exclude-standard'] : []), '--', 'desktop'], { encoding: 'utf8' })
    .split('\0').filter(Boolean);
  for (const rel of desktopFiles) {
    const from = join(root, rel);
    if (!existsSync(from)) continue; // deleted in the working tree (dirty builds only)
    mkdirSync(dirname(join(dist, rel)), { recursive: true });
    cpSync(from, join(dist, rel));
  }

  // 3. @tauri-apps/api: ESM files only (no .cjs, .d.ts, maps), plus licenses.
  if (!existsSync(tauriApi)) fail('node_modules/@tauri-apps/api is missing. Run: npm install');
  const apiOut = join(dist, 'vendor', 'tauri-api');
  for (const file of walk(tauriApi)) {
    const rel = relative(tauriApi, file);
    const keep = (rel.endsWith('.js') && !rel.split(sep).includes('node_modules')) || /^LICENSE/.test(rel) || rel === 'package.json';
    if (!keep) continue;
    mkdirSync(dirname(join(apiOut, rel)), { recursive: true });
    cpSync(file, join(apiOut, rel));
  }

  // 4. popup.html: the only change to Akari's files.
  const popup = join(dist, 'src', 'popup', 'popup.html');
  try {
    writeFileSync(popup, injectPopupHtml(readFileSync(popup, 'utf8')));
  } catch (e) {
    fail(e.message);
  }

  check(tracked);
  console.log(`build-frontend: dist/ built from vendor/akari ${head.slice(0, 7)}${status.trim() ? ' (dirty)' : ''}`);
}

/** The git blob id of a file's bytes (what `git ls-files -s` reports). */
export function gitBlobId(bytes) {
  return createHash('sha1').update(`blob ${bytes.length}\0`).update(bytes).digest('hex');
}

function check(tracked) {
  const problems = [];
  // Akari's files must match the commit's content, not just look clean to `git status`
  // (assume-unchanged / skip-worktree files are not reported as modified).
  const blobs = new Map(
    git('ls-files', '-s', '-z', '--', 'extension/src', 'extension/LICENSE', 'extension/THIRD_PARTY_NOTICES.md')
      .split('\0').filter(Boolean)
      .map((line) => {
        const [meta, path] = line.split('\t');
        return [path, meta.split(' ')[1]];
      }),
  );
  for (const [rel, blob] of blobs) {
    if (gitBlobId(readFileSync(join(akari, rel))) !== blob) {
      const msg = `vendor/akari/${rel} differs from the committed content`;
      if (allowDirty) console.warn(`build-frontend: warning: ${msg}`);
      else problems.push(msg);
    }
  }
  // The two lines sit exactly where they belong.
  const lines = readFileSync(join(dist, 'src', 'popup', 'popup.html'), 'utf8').split(/\r?\n/).map((l) => l.trim());
  if (lines[lines.indexOf(SHIM_LINE) + 1] !== THEME_MARK) problems.push('the shim line is not right before theme.js');
  if (lines[lines.indexOf(CSS_LINE) + 1] !== HEAD_END) problems.push('the desktop.css line is not right before </head>');
  // Every tracked file is in dist/src and identical (popup.html checked separately).
  for (const rel of tracked) {
    const src = join(akari, rel);
    const out = join(dist, 'src', relative('extension/src', rel));
    if (!existsSync(out)) problems.push(`missing ${out}`);
    else if (!rel.endsWith('popup/popup.html') && sha(src) !== sha(out)) problems.push(`changed ${rel}`);
  }
  // popup.html differs from the original by exactly the two lines.
  const original = readFileSync(join(ext, 'src', 'popup', 'popup.html'), 'utf8');
  const built = readFileSync(join(dist, 'src', 'popup', 'popup.html'), 'utf8');
  const eol = built.includes('\r\n') ? '\r\n' : '\n';
  const without = built.split(eol).filter((l) => l !== SHIM_LINE && l !== CSS_LINE).join(eol);
  if (without !== original) problems.push('popup.html differs from the original by more than the two added lines');
  // The two lines point at files that exist.
  for (const p of ['desktop/shim/chrome.js', 'desktop/desktop.css']) {
    if (!existsSync(join(dist, p))) problems.push(`missing dist/${p}`);
  }
  // Every "Full license text" path in THIRD_PARTY_NOTICES.md exists under dist/.
  const notices = readFileSync(join(dist, 'THIRD_PARTY_NOTICES.md'), 'utf8');
  for (const row of notices.split(/\r?\n/).filter((l) => l.startsWith('|'))) {
    const cells = row.split('|').slice(1, -1).map((c) => c.trim());
    const last = cells.at(-1) || '';
    for (const m of last.matchAll(/`(src\/[^`]+)`/g)) {
      if (!existsSync(join(dist, m[1]))) problems.push(`license file listed in THIRD_PARTY_NOTICES.md is missing: ${m[1]}`);
    }
  }
  if (!existsSync(join(dist, 'LICENSE'))) problems.push('missing dist/LICENSE');
  // The tauri-api ESM only imports relative paths.
  const apiOut = join(dist, 'vendor', 'tauri-api');
  if (!existsSync(join(apiOut, 'core.js'))) problems.push('missing dist/vendor/tauri-api/core.js');
  if (!readdirSync(apiOut).some((f) => /^LICENSE/.test(f))) problems.push('missing @tauri-apps/api license files');
  for (const file of walk(apiOut).filter((f) => f.endsWith('.js'))) {
    const text = readFileSync(file, 'utf8');
    // Real statements start at the beginning of a line; usage examples in JSDoc start with " * ".
    for (const m of text.matchAll(/^(?:import|export)\b[^;'"]*?(?:\bfrom\s*)?['"]([^'"]+)['"]/gm)) {
      if (!m[1].startsWith('./') && !m[1].startsWith('../')) problems.push(`non-relative import "${m[1]}" in ${relative(dist, file)}`);
    }
  }
  if (problems.length) fail(`checks failed:\n  ${problems.join('\n  ')}`);
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) main();
