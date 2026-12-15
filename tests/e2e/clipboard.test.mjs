// Only this WebView2 suite uses the real Windows clipboard. Use a temporary
// vault, avoid exposing clipboard contents to Node, and restore after each case.
import { test, before, after } from 'node:test';
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import {
  VISIBLE, appEnv, appWindow as windowAction, build, connectCDP, exe, findPage, killTree, ps, removeTestRunKey,
  root, seedSettings, sleep, testRunKey, until, waitForExit, watchPageErrors,
} from './harness.mjs';

const port = 9300 + Math.floor(Math.random() * 500);
const work = mkdtempSync(join(tmpdir(), 'akari-e2e-clipboard-'));
const dataDir = join(work, 'data');
const runId = `e2e-clipboard-${process.pid}`;
const problems = [];
let app;
let browser;
let page;

/** Minimize, restore, resize or (visible mode) bring the app window forward. */
const appWindow = (action, ...args) => windowAction(app.pid, action, ...args);
const send = (msg) => page.evaluate((m) => chrome.runtime.sendMessage(m), msg);
/** The vault is still unlocked (an earlier step must not have locked it). */
async function assertUnlocked(where) {
  const st = await send({ type: 'vault/status' });
  assert.deepEqual(st?.data, { initialized: true, locked: false, passwordless: false }, `${where}: ${JSON.stringify(st)}`);
}
const invoke = (cmd, args) => page.evaluate(([c, a]) => window.__TAURI_INTERNALS__.invoke(c, a), [cmd, args]);

before(async () => {
  build();
  seedSettings(dataDir);
  const env = appEnv({ port, userData: join(work, 'webview'), dataDir, runKey: testRunKey(runId) });
  app = spawn(exe, [], { env, stdio: 'ignore' });
  browser = await connectCDP(port);
  page = await findPage(browser, '/src/popup/popup.html');
  assert.ok(page, 'the popup page is open');
  await watchPageErrors(page, problems);
  await page.waitForSelector('#gate.on[data-mode="setup"]');
  await page.fill('#setupPw', 'dummy clipboard test password');
  await page.fill('#setupPw2', 'dummy clipboard test password');
  await page.click('#setupSubmit');
  await page.waitForSelector('#app[data-phase="main"]');
  await assertUnlocked('after setup');
});

after(async () => {
  try {
    await browser?.close();
  } finally {
    killTree(app);
    removeTestRunKey(runId);
    rmSync(work, { recursive: true, force: true, maxRetries: 10, retryDelay: 300 });
  }
  assert.deepEqual(problems, [], 'no console errors, CSP violations or IPC fallbacks');
});

// Only the helper keeps the original text. On completion it restores it only if
// this test still owns the value. Neither the command line nor IPC carries it.
async function protectClipboard(t, expected) {
  const helper = spawn('powershell.exe', ['-Sta', '-NoProfile', '-NonInteractive', '-Command', `
    $ErrorActionPreference = 'Stop'
    Add-Type -AssemblyName System.Windows.Forms
    . $env:AKARI_CLIPBOARD_GUARD
    Invoke-ClipboardGuard ([System.Windows.Forms.Clipboard]) {
      [Console]::WriteLine('ready')
      [Console]::Out.Flush()
      ConvertFrom-Json -InputObject ([Console]::ReadLine())
    }
  `], {
    windowsHide: true, stdio: ['pipe', 'pipe', 'ignore'],
    env: { ...process.env, AKARI_CLIPBOARD_GUARD: join(root, 'tests', 'e2e', 'clipboard-guard.ps1') },
  });
  let output = '';
  helper.stdout.on('data', (chunk) => { output += chunk; });
  t.after(async () => {
    if (helper.exitCode === null) helper.stdin.end(JSON.stringify(expected) + '\n');
    const code = await waitForExit(helper, 10000);
    if (code === null) killTree(helper);
    assert.equal(code, 0, 'clipboard guard exited successfully');
  });
  assert.equal(await until(() => output.trim() === 'ready' || helper.exitCode !== null, true), true);
  assert.equal(output.trim(), 'ready', 'clipboard must be empty or contain only unprotected plain text');
}

function assertClipboard(expected, message) {
  const matches = ps(`Add-Type -AssemblyName System.Windows.Forms; [string]::Equals([System.Windows.Forms.Clipboard]::GetText(), '${expected.replaceAll("'", "''")}', [StringComparison]::Ordinal)`);
  assert.equal(matches, 'True', message || 'clipboard matches test text');
}

test('a secret copy carries the clipboard-history exclusion formats; a plain one does not', async (t) => {
  await protectClipboard(t, ['akari-e2e-secret', 'akari-e2e-user']);
  const formats = () => ps('Add-Type -AssemblyName System.Windows.Forms; [System.Windows.Forms.Clipboard]::GetDataObject().GetFormats() -join ","').split(',');
  await invoke('clipboard_copy', { text: 'akari-e2e-secret', secret: true, clearSeconds: 0 });
  assertClipboard('akari-e2e-secret');
  const secret = formats();
  for (const f of ['ExcludeClipboardContentFromMonitorProcessing', 'CanIncludeInClipboardHistory', 'CanUploadToCloudClipboard']) {
    assert.ok(secret.includes(f), `${f} in ${secret}`);
  }
  await invoke('clipboard_copy', { text: 'akari-e2e-user', secret: false, clearSeconds: 0 });
  assertClipboard('akari-e2e-user');
  assert.ok(!formats().includes('ExcludeClipboardContentFromMonitorProcessing'));
  await assertUnlocked('after clipboard_copy');
});

test('the clipboard is cleared even when the Akari window is not focused', async (t) => {
  await protectClipboard(t, ['akari-e2e-clipboard-marker', '']);
  // The popup's own order (state.js copyText): platform.copy, then clipboard/scheduleClear.
  await page.evaluate(() => globalThis.__akariPlatform.copy('akari-e2e-clipboard-marker', { secret: true }));
  assertClipboard('akari-e2e-clipboard-marker');
  // Show the page's real focus state (Playwright emulates focus by default),
  // then minimize the window so the document is not focused.
  // Quiet mode minimizes without activating anything; WebView2 then keeps its
  // internal focus, so only the visible mode can check that focus was lost.
  // The clear itself runs in Rust and does not depend on focus either way.
  const cdp = await page.context().newCDPSession(page);
  await cdp.send('Emulation.setFocusEmulationEnabled', { enabled: false });
  assert.equal(appWindow(VISIBLE ? 'minimize-deactivate' : 'minimize'), 'ok');
  try {
    if (VISIBLE) {
      // Minimizing takes effect asynchronously; wait for the page to see it.
      let focused = true;
      for (let i = 0; i < 30 && focused; i++) {
        await sleep(100);
        focused = await page.evaluate(() => document.hasFocus());
      }
      assert.equal(focused, false, 'the document has lost focus');
    }
    const res = await send({ type: 'clipboard/scheduleClear', seconds: 1 });
    assert.equal(res.ok, true, JSON.stringify(res));
    await sleep(2500);
    assertClipboard('', 'Rust cleared the clipboard');
  } finally {
    appWindow(VISIBLE ? 'restore-activate' : 'restore');
    await cdp.send('Emulation.setFocusEmulationEnabled', { enabled: true });
  }
  await assertUnlocked('after minimizing and restoring the window');
});

test('the clipboard is not cleared once something else replaced Akari\'s value', async (t) => {
  await protectClipboard(t, ['akari-e2e-own', 'copied by someone else']);
  await invoke('clipboard_copy', { text: 'akari-e2e-own', secret: true, clearSeconds: 1 });
  ps("Set-Clipboard -Value 'copied by someone else'");
  await sleep(2500);
  assertClipboard('copied by someone else');
  await assertUnlocked('after a clipboard alarm');
});
