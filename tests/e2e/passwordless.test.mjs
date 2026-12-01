// End-to-end test of a vault without a master password in the real app (Windows only).
//
// What is checked here:
//   - "Use without a password" on the first screen creates the vault and opens it
//   - nothing locks it: the tray's "Lock", Windows lock and sleep leave it open
//   - hidden, it is not "locked and hidden": the WebView stays
//   - after Quit, and even without keep.bin, the next start opens it with no lock screen
//
// Quiet like the other E2E files: the window is off-screen and never focused.

import { test, before, after } from 'node:test';
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { existsSync, mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import {
  appEnv, appWindow, build, connectCDP, exe, findPage, killTree, removeTestRunKey, seedSettings, sleep, systemEvent,
  testRunKey, trayHook, until, waitForExit, webviewChildren,
} from './harness.mjs';

const PORT = 9800 + Math.floor(Math.random() * 150);
const work = mkdtempSync(join(tmpdir(), 'akari-e2e-passwordless-'));
const dataDir = join(work, 'data');
const userData = join(work, 'webview');
const runId = `e2e-nopw-${process.pid}`;
const env = appEnv({ port: PORT, userData, dataDir, runKey: testRunKey(runId) });

let app = null;
const started = [];
let browser = null;
let page = null;

const send = (msg) => page.evaluate((m) => chrome.runtime.sendMessage(m), msg);
const status = async () => (await send({ type: 'vault/status' }))?.data;
const windowState = () => appWindow(app.pid, 'state');

function start() {
  killTree(app);
  app = spawn(exe, [], { env, stdio: 'ignore' });
  started.push(app);
}

async function attach() {
  await detach();
  browser = await connectCDP(PORT);
  page = await findPage(browser, '/src/popup/popup.html');
  assert.ok(page, 'the popup page is open in the main window');
}

async function detach() {
  const old = browser;
  browser = null;
  page = null;
  if (old) await Promise.race([old.close().catch(() => {}), sleep(3000)]);
}

async function quit() {
  await detach();
  assert.equal(await trayHook(env, 'quit'), 0);
  assert.equal(await waitForExit(app, 15000), 0, 'the app ended after "Quit"');
}

before(() => {
  build();
  seedSettings(dataDir);
});

after(async () => {
  await detach();
  for (const child of started) killTree(child);
  removeTestRunKey(runId);
  rmSync(work, { recursive: true, force: true, maxRetries: 10, retryDelay: 300 });
});

test('the first screen creates a vault without a password, and it opens at once', async () => {
  start();
  await attach();
  await page.waitForSelector('#gate.on[data-mode="setup"]', { timeout: 30000 });
  await page.click('#noPwOpen');
  await page.click('#noPwCreate');
  await page.waitForSelector('#app[data-phase="main"]', { timeout: 30000 });
  assert.deepEqual(await status(), { initialized: true, locked: false, passwordless: true });
  assert.equal(await page.isVisible('#lockBtn'), false, 'no lock button');
  assert.ok(existsSync(join(dataDir, 'keep.bin')), 'the key is kept like "never lock"');
  const saved = await send({ type: 'vault/saveItem', item: { type: 'login', title: 'Open', username: 'u', password: 'open-password-1', vault: 'personal' } });
  assert.equal(saved.ok, true, JSON.stringify(saved));

  // The Desktop page: the two lock switches, when on, say they do nothing until a master password is set;
  // when off, the usual "stays unlocked" is already true.
  await page.click('#menuBtn');
  await page.click('#openSettings');
  await page.waitForSelector('#setSheet.open');
  await page.click('#hostOpen');
  await page.waitForSelector('#hostPage .set-group', { timeout: 15000 });
  const lockGroup = page.locator('#hostPage .set-group').filter({ has: page.locator('.set-head', { hasText: /^ロック$/ }) });
  assert.deepEqual(await lockGroup.locator('.set-hint').allTextContents(),
    Array(2).fill('マスターパスワードがないので、いまは何もしません。マスターパスワードを設定すると働きます'));
  assert.equal(await lockGroup.locator('.set-row').count(), 2, 'just the two switches');
  const windowsLock = lockGroup.locator('.set-row').first();
  const hintIs = (text) => page.waitForFunction(({ text }) => [...document.querySelectorAll('#hostPage .set-group')]
    .find((g) => g.querySelector('.set-head')?.textContent === 'ロック')?.querySelector('.set-hint')?.textContent === text, { text });
  await windowsLock.locator('button', { hasText: 'オフ' }).click();
  await hintIs('Windows をロックしても、Akari はひらいたままです');
  await windowsLock.locator('button', { hasText: 'オン' }).click();
  await hintIs('マスターパスワードがないので、いまは何もしません。マスターパスワードを設定すると働きます');
});

test('nothing locks it: tray Lock, Windows lock and sleep', async () => {
  await page.evaluate(() => { window.__samePage = true; });
  assert.equal(await trayHook(env, 'lock'), 0);
  for (const event of ['lock', 'disconnect', 'suspend']) assert.equal(systemEvent(app.pid, event), 'ok');
  await sleep(2000);
  assert.equal(await page.evaluate(() => window.__samePage === true), true, 'the page was not replaced');
  assert.equal(await page.isVisible('#gate.on'), false, 'no lock screen');
  assert.equal((await status()).locked, false);
  assert.ok(existsSync(join(dataDir, 'keep.bin')));
  assert.equal(systemEvent(app.pid, 'resume'), 'ok');
});

test('hidden, the WebView stays: there is nothing locked to tear down', async () => {
  assert.equal(appWindow(app.pid, 'close'), 'ok');
  assert.equal(await until(windowState, 'hidden'), 'hidden');
  await sleep(2000);
  assert.equal(windowState(), 'hidden', 'not destroyed');
  assert.ok(webviewChildren(app.pid) > 0);
  assert.equal(await trayHook(env, 'open'), 0);
  assert.equal(await until(windowState, 'visible'), 'visible');
});

test('the next start opens it without a lock screen, even when keep.bin is gone', async () => {
  await quit();
  assert.ok(existsSync(join(dataDir, 'keep.bin')), 'Quit keeps keep.bin, as with "never lock"');
  for (const removeKeep of [false, true]) {
    if (removeKeep) rmSync(join(dataDir, 'keep.bin'));
    start();
    await attach();
    await page.waitForSelector('#app[data-phase="main"] .row', { timeout: 30000 });
    assert.equal(await page.isVisible('#gate.on'), false, removeKeep ? 'no keep.bin' : 'with keep.bin');
    assert.equal((await send({ type: 'vault/getAll' })).data.items[0].title, 'Open');
    await quit();
  }
  assert.ok(existsSync(join(dataDir, 'keep.bin')), 'the kept key is written again');
});
