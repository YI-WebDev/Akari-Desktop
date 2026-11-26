#!/usr/bin/env node
// Runs the WebView2 E2E tests.
//
//   node scripts/e2e.mjs            quiet (default): the app window opens off-screen, never takes
//                                   the focus and has no taskbar button. The F5 test (needs the
//                                   window in front) and the save-dialog test (the dialog always
//                                   takes the foreground) are skipped.
//   node scripts/e2e.mjs --visible  the window is on screen and comes to the front; every test runs.
//
// Both modes use the real clipboard; the tests put your clipboard text back when they finish.

import { spawnSync } from 'node:child_process';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const visible = process.argv.includes('--visible');
const result = spawnSync(process.execPath, ['--test', '--test-concurrency=1', join('tests', 'e2e', '**', '*.test.mjs')], {
  cwd: root,
  stdio: 'inherit',
  env: { ...process.env, AKARI_E2E_VISIBLE: visible ? '1' : '' },
});
process.exit(result.status ?? 1);
