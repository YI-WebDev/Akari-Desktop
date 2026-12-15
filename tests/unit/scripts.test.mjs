// The npm scripts: each one points at something that exists, and the dev
// launcher refuses what it must refuse before it builds or starts anything.

import { test, after } from 'node:test';
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = resolve(dirname(fileURLToPath(import.meta.url)), '..', '..');
const pkg = JSON.parse(readFileSync(join(root, 'package.json'), 'utf8'));
const dev = join(root, 'scripts', 'dev.mjs');

test('the tray helper retries only a busy executable before launch and gives up on persistent errors', async () => {
  const { startTrayHelper } = await import('../e2e/harness.mjs');
  const busy = Object.assign(new Error('test process busy'), { code: 'EBUSY' });
  const child = { exitCode: 1 };
  let attempts = 0;
  assert.equal(await startTrayHelper(() => {
    if (++attempts === 1) throw busy;
    return child;
  }), child, 'a started process is never retried, even if it reports failure');
  assert.equal(attempts, 2);
  attempts = 0;
  await assert.rejects(startTrayHelper(() => { attempts++; throw busy; }), (error) => error === busy);
  assert.equal(attempts, 3);
  attempts = 0;
  const denied = Object.assign(new Error('denied'), { code: 'EACCES' });
  await assert.rejects(startTrayHelper(() => { attempts++; throw denied; }), (error) => error === denied);
  assert.equal(attempts, 1);
});

test('every node script in package.json exists, and the cargo ones name real packages', () => {
  for (const [name, cmd] of Object.entries(pkg.scripts)) {
    for (const m of cmd.matchAll(/node (scripts\/[\w-]+\.mjs)/g)) assert.ok(existsSync(join(root, m[1])), `${name}: ${m[1]}`);
  }
  assert.match(readFileSync(join(root, 'crates', 'akari-appfill', 'Cargo.toml'), 'utf8'), /\[\[bin\]\]\r?\nname = "akari-appfill-testapp"/, 'npm run testapp');
  assert.match(readFileSync(join(root, 'src-tauri', 'Cargo.toml'), 'utf8'), /^name = "akari-desktop"$/m, 'dev.mjs builds and starts this package');
  assert.equal(pkg.scripts.dev, 'node scripts/dev.mjs');
  assert.equal(pkg.scripts['dev:real'], 'node scripts/dev.mjs --real-data');
});

// Run in a fenced-off environment: with no PATH, nothing after the argument
// check can start (tasklist, git, cargo, the app), and TEMP is a throwaway
// folder, so even a broken check can neither build, open a window, nor empty
// the developer's own %TEMP%\akari-dev.
const fence = mkdtempSync(join(tmpdir(), 'akari-dev-test-'));
after(() => rmSync(fence, { recursive: true, force: true }));
const run = (...args) => spawnSync(process.execPath, [dev, ...args], {
  cwd: root,
  encoding: 'utf8',
  timeout: 20000,
  env: { ...process.env, PATH: '', Path: '', TEMP: fence, TMP: fence },
});

test('in the fenced environment, even accepted options stop before the build', () => {
  mkdirSync(join(fence, 'akari-dev'), { recursive: true });
  writeFileSync(join(fence, 'akari-dev', 'keep.txt'), 'x');
  const r = run('--fresh');
  assert.notEqual(r.status, 0);
  assert.match(r.stderr, /ENOENT/, 'tasklist could not start');
  assert.ok(!/build-frontend|Compiling|Finished|dev: (a separate|the real)/.test(r.stdout + r.stderr), 'nothing was built or started');
  assert.ok(existsSync(join(fence, 'akari-dev', 'keep.txt')), 'nothing was emptied');
});

test('dev.mjs never empties the real vault and refuses unknown options, before building anything', () => {
  const both = run('--real-data', '--fresh');
  assert.equal(both.status, 1);
  assert.match(both.stderr, /never used with --real-data/);
  const unknown = run('--fresh', '--data=C:\\');
  assert.equal(unknown.status, 1);
  assert.match(unknown.stderr, /unknown option --data=C:\\/);
  for (const r of [both, unknown]) assert.ok(!/build-frontend|Compiling|Finished/.test(r.stdout + r.stderr), 'stopped before the build');
});

test('dev.mjs passes on no AKARI_DESKTOP_* switch from the shell, and empties only its own folder', () => {
  const src = readFileSync(dev, 'utf8');
  assert.match(src, /filter\(\(\[k\]\) => !k\.toUpperCase\(\)\.startsWith\('AKARI_DESKTOP_'\)\)/);
  assert.match(src, /const SANDBOX = join\(tmpdir\(\), 'akari-dev'\);/);
  // The only removal is of SANDBOX, and only without --real-data.
  assert.deepEqual([...src.matchAll(/rmSync\((\w+)/g)].map((m) => m[1]), ['SANDBOX']);
  assert.match(src, /if \(realData\) \{[\s\S]*?\} else \{\s*if \(fresh && existsSync\(SANDBOX\)\) \{\s*rmSync\(SANDBOX/);
});

test('with the separate vault, "start at sign-in" goes to a key the debug build accepts as a test key', () => {
  const src = readFileSync(dev, 'utf8');
  const key = /const DEV_RUN_KEY = '([^']+)';/.exec(src)?.[1]?.replaceAll('\\\\', '\\');
  assert.equal(key, 'Software\\Akari-Desktop-Test\\dev\\Run');
  // The rule of is_test_run_key in src-tauri/src/testenv.rs.
  const rust = readFileSync(join(root, 'src-tauri', 'src', 'testenv.rs'), 'utf8');
  assert.match(rust, /const TEST_KEY_PREFIX: &str = "Software\\\\Akari-Desktop-Test\\\\";/);
  const rest = key.slice('Software\\Akari-Desktop-Test\\'.length);
  assert.ok(rest && rest.length <= 100 && /^[A-Za-z0-9\\-]+$/.test(rest) && !rest.includes('\\\\'));
  // Set only in the branch without --real-data, after the shell's own switches were dropped.
  assert.match(src, /\} else \{[\s\S]*?env\.AKARI_DESKTOP_DATA_DIR = SANDBOX;\s*(?:\/\/[^\n]*\n\s*)*env\.AKARI_DESKTOP_RUN_KEY = DEV_RUN_KEY;/);
});
