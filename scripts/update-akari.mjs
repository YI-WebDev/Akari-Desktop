#!/usr/bin/env node
// Moves the vendor/akari submodule to a new Akari commit and lists what changed,
// grouped by the places Akari Desktop depends on. It never commits.
// See docs/UI-SHARING.md §2.2.
//
// Usage: node scripts/update-akari.mjs <tag|sha|origin/main> [--allow-branch]

import { execFileSync } from 'node:child_process';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const akari = join(root, 'vendor', 'akari');
const args = process.argv.slice(2);
const target = args.find((a) => !a.startsWith('--'));
const allowBranch = args.includes('--allow-branch');

const git = (...a) => execFileSync('git', ['-C', akari, ...a], { encoding: 'utf8' }).trim();
const fail = (msg) => {
  console.error(`update-akari: ${msg}`);
  process.exit(1);
};

// Where Akari Desktop depends on Akari, and what to re-check when it changes.
const WATCH = [
  [/^extension\/src\/background\//, 'new chrome.* use, import-time side effects, new register(): shim API table, fixed errors, modules not loaded (UI-SHARING.md 3.3, 3.6, 3.7)'],
  [/^extension\/src\/shared\/messages\.js$/, 'MSG / ERR changes (UI-SHARING.md 3.6)'],
  [/^extension\/src\/shared\/storage-keys\.js$/, 'Rust key allowlist (ARCHITECTURE.md 6.5)'],
  [/^extension\/src\/popup\/popup\.html$/, 'injection markers and static text (UI-SHARING.md 2.3, 6.3)'],
  [/^extension\/src\/(popup\/.*\.css|shared\/tokens\.css)$/, 'desktop.css selectors and the 680x480 frame (UI-SHARING.md 7)'],
  [/^extension\/src\/(popup|shared|lib)\//, 'chrome.* use and browser wording (UI-SHARING.md 5, 6.1)'],
  [/^extension\/(THIRD_PARTY_NOTICES\.md|LICENSE)$|third_party\//, 'bundled license files (UI-SHARING.md 2.5)'],
];

function main() {
  if (!target) fail('usage: node scripts/update-akari.mjs <tag|sha|origin/main> [--allow-branch]');
  if (git('status', '--porcelain')) fail('vendor/akari has local changes. Commit or discard them first.');

  git('fetch', '--tags', 'origin');
  const old = git('rev-parse', 'HEAD');
  let next;
  try {
    next = git('rev-parse', '--verify', `${target}^{commit}`);
  } catch {
    fail(`cannot resolve "${target}"`);
  }
  let onMain = true;
  try {
    git('merge-base', '--is-ancestor', next, 'origin/main');
  } catch {
    onMain = false;
  }
  if (!onMain && !allowBranch) fail(`${next.slice(0, 7)} is not on origin/main. Pass --allow-branch to use it anyway.`);
  if (next === old) {
    console.log(`update-akari: already at ${old.slice(0, 7)}`);
    return;
  }

  git('checkout', '--detach', next);
  const changes = git('diff', '--name-status', old, next).split('\n').filter(Boolean);
  console.log(`update-akari: vendor/akari ${old.slice(0, 7)} -> ${next.slice(0, 7)} (${changes.length} files)\n`);
  for (const line of changes) console.log(`  ${line}`);

  const hits = new Map();
  for (const line of changes) {
    const path = line.split('\t').at(-1);
    for (const [re, what] of WATCH) {
      if (re.test(path)) {
        if (!hits.has(what)) hits.set(what, []);
        hits.get(what).push(path);
      }
    }
  }
  if (hits.size) {
    console.log('\nRe-check:');
    for (const [what, paths] of hits) console.log(`  - ${what}\n      ${paths.join('\n      ')}`);
  }
  console.log(`
Next:
  npm run build:frontend
  npm test
  (visual and E2E checks, docs/UI-SHARING.md §10)
  git add vendor/akari
  git commit -m "chore: bump akari to ${next.slice(0, 7)}"`);
}

main();
