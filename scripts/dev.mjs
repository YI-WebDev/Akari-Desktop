#!/usr/bin/env node
// Builds the debug build of Akari Desktop and starts it (Windows only).
//
//   npm run dev               a separate vault in %TEMP%\akari-dev; the real %APPDATA%\Akari is never read,
//                             and "start at sign-in" writes a test key, not the real Run key
//   npm run dev -- --fresh    the same, after emptying that folder (start with a new vault)
//   npm run dev:real          the real vault in %APPDATA%\Akari and the real Run key, as the installed app uses them
//
// Not `tauri dev`: without a devUrl, the Tauri CLI serves dist/ from its own
// localhost server, and the app loads only its own pages
// (https://tauri.localhost, is_app_url in src-tauri/src/window.rs).
//
// The pages are built with --allow-dirty, so uncommitted and untracked files
// in desktop/ are included (the installer build takes committed files only).
// Ends when the app ends (the tray's 「終了」). Run it again after a change.

import { execFileSync, spawn } from 'node:child_process';
import { existsSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const KNOWN = ['--fresh', '--real-data'];
const SANDBOX = join(tmpdir(), 'akari-dev');
// Accepted by is_test_run_key in src-tauri/src/testenv.rs (only keys under Software\Akari-Desktop-Test\).
const DEV_RUN_KEY = 'Software\\Akari-Desktop-Test\\dev\\Run';

const fail = (msg) => {
  console.error(`dev: ${msg}`);
  process.exit(1);
};

const args = process.argv.slice(2);
const unknown = args.filter((a) => !KNOWN.includes(a));
if (unknown.length) fail(`unknown option ${unknown.join(' ')} (use --fresh or --real-data)`);
const realData = args.includes('--real-data');
const fresh = args.includes('--fresh');
if (realData && fresh) fail('--fresh empties the separate vault only; it is never used with --real-data');
if (process.platform !== 'win32') fail('Akari Desktop runs on Windows only');

// A second start would only hand over to the running app (single instance) and exit.
for (const image of ['akari-desktop.exe', 'Akari.exe']) {
  const out = execFileSync('tasklist', ['/FI', `IMAGENAME eq ${image}`, '/FO', 'CSV', '/NH'], { encoding: 'utf8' });
  if (out.toLowerCase().includes(`"${image.toLowerCase()}"`)) {
    fail(`Akari Desktop is running (${image}). End it from the tray (「終了」) first; a second start would only bring the running one to the front.`);
  }
}

execFileSync(process.execPath, [join(root, 'scripts', 'build-frontend.mjs'), '--allow-dirty'], { cwd: root, stdio: 'inherit' });
execFileSync('cargo', ['build', '-p', 'akari-desktop'], { cwd: root, stdio: 'inherit' });

// Only what this script sets: switches left in the shell (a data folder, the
// quiet test mode, a test Run key, no shortcut) are not passed on.
const env = Object.fromEntries(Object.entries(process.env).filter(([k]) => !k.toUpperCase().startsWith('AKARI_DESKTOP_')));
if (realData) {
  console.log(`dev: the real vault (${join(process.env.APPDATA ?? '%APPDATA%', 'Akari')})`);
} else {
  if (fresh && existsSync(SANDBOX)) {
    rmSync(SANDBOX, { recursive: true, force: true, maxRetries: 5, retryDelay: 300 });
    console.log(`dev: emptied ${SANDBOX}`);
  }
  env.AKARI_DESKTOP_DATA_DIR = SANDBOX;
  // "Start at sign-in" goes to a test key too: in the real Run key it would
  // replace (or, switched off, remove) the installed app's own value.
  env.AKARI_DESKTOP_RUN_KEY = DEV_RUN_KEY;
  console.log(`dev: a separate vault in ${SANDBOX}; start at sign-in goes to HKCU\\${DEV_RUN_KEY}`);
}

const app = spawn(join(root, 'target', 'debug', 'akari-desktop.exe'), [], { cwd: root, env, stdio: 'inherit' });
app.on('error', (e) => fail(e.message));
app.on('exit', (code) => process.exit(code ?? 1));
