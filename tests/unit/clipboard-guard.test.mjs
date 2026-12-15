import { test } from 'node:test';
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';

const e2e = new URL('../e2e/', import.meta.url);

test('the UI suite has no clipboard hooks and the full E2E glob still includes all three copy tests', () => {
  const read = (name) => readFileSync(new URL(name, e2e), 'utf8');
  assert.doesNotMatch(read('webview2.test.mjs'), /Get-Clipboard|Set-Clipboard|clipboard_copy|clipboard-guard|\.copy\(/i);
  assert.equal(read('clipboard.test.mjs').match(/^test\('.*clipboard/gm)?.length, 3);
  assert.match(read('../../scripts/e2e.mjs'), /'tests', 'e2e', '\*\*', '\*\.test\.mjs'/);
});

test('clipboard cleanup preserves exact text, distinguishes empty and leaves unrelated updates alone', {
  skip: process.platform !== 'win32',
}, () => {
  // Invoke just the guard function with a fake type. Never load Windows Forms or access the real clipboard.
  const script = fileURLToPath(new URL('clipboard-guard.ps1', e2e));
  const source = readFileSync(script, 'utf8');
  assert.doesNotMatch(source, /Windows\.Forms|Get-Clipboard|Set-Clipboard|Add-Type/i);
  const result = spawnSync('powershell.exe', ['-NoProfile', '-NonInteractive', '-Command', `
    $ErrorActionPreference = 'Stop'
    class FakeClipboard {
      static [string] $Value
      static [bool] $Image
      static [string[]] $Formats = @('UnicodeText', 'Locale')
      static [FakeClipboard] GetDataObject() { return [FakeClipboard]::new() }
      [string[]] GetFormats([bool] $convert) {
        if ([FakeClipboard]::Image) { return @('Bitmap') }
        return [FakeClipboard]::Formats
      }
      static [string] GetText() { return [FakeClipboard]::Value }
      static [void] SetText([string] $value) { [FakeClipboard]::Value = $value }
      static [void] Clear() { [FakeClipboard]::Value = '' }
    }
    . $env:AKARI_CLIPBOARD_GUARD_TEST
    foreach ($text in @('', ' ', "  line\`r\`nend\`t ", [string][char]0x706f)) {
      [FakeClipboard]::Value = $text
      Invoke-ClipboardGuard ([FakeClipboard]) { [FakeClipboard]::Value = 'dummy'; 'dummy' }
      if ([FakeClipboard]::Value -cne $text) { throw 'original text lost' }
    }
    [FakeClipboard]::Value = 'old'
    Invoke-ClipboardGuard ([FakeClipboard]) { [FakeClipboard]::Value = ''; '' }
    if ([FakeClipboard]::Value -cne 'old') { throw 'failed to restore after a clear' }
    foreach ($last in @('dummy', '')) {
      Invoke-ClipboardGuard ([FakeClipboard]) {
        [FakeClipboard]::Value = $last
        ConvertFrom-Json -InputObject '["dummy",""]'
      }
      if ([FakeClipboard]::Value -cne 'old') { throw 'failed to restore with the JSON list of test values' }
    }
    Invoke-ClipboardGuard ([FakeClipboard]) { [FakeClipboard]::Value = 'different'; 'dummy' }
    if ([FakeClipboard]::Value -cne 'different') { throw 'overwrote another application' }
    Invoke-ClipboardGuard ([FakeClipboard]) { [FakeClipboard]::Value = ''; [FakeClipboard]::Image = $true; '' }
    if ([FakeClipboard]::Value -cne '') { throw 'overwrote an image' }
    [FakeClipboard]::Image = $false
    foreach ($format in @('ExcludeClipboardContentFromMonitorProcessing', 'CanIncludeInClipboardHistory',
        'CanUploadToCloudClipboard', 'WaveAudio', 'FileDrop', 'HTML Format')) {
      [FakeClipboard]::Formats = @('UnicodeText', $format)
      [FakeClipboard]::Value = 'protected'
      $blocked = $false
      try { Invoke-ClipboardGuard ([FakeClipboard]) { [FakeClipboard]::Value = 'touched'; 'dummy' } }
      catch { $blocked = $true }
      if (-not $blocked -or [FakeClipboard]::Value -cne 'protected') { throw 'unsupported format touched' }
      [FakeClipboard]::Formats = @('UnicodeText')
      Invoke-ClipboardGuard ([FakeClipboard]) {
        [FakeClipboard]::Formats = @($format)
        [FakeClipboard]::Value = ''
        ''
      }
      if ([FakeClipboard]::Value -cne '') { throw 'overwrote non-text data' }
    }
    [FakeClipboard]::Formats = @('Text')
    [FakeClipboard]::Value = 'before'
    Invoke-ClipboardGuard ([FakeClipboard]) {
      [FakeClipboard]::Formats = @('UnicodeText', 'ExcludeClipboardContentFromMonitorProcessing',
        'CanIncludeInClipboardHistory', 'CanUploadToCloudClipboard')
      [FakeClipboard]::Value = 'dummy'
      ConvertFrom-Json -InputObject '["dummy",""]'
    }
    if ([FakeClipboard]::Value -cne 'before') { throw 'test secret was not cleaned up' }
  `], { encoding: 'utf8', windowsHide: true, env: { ...process.env, AKARI_CLIPBOARD_GUARD_TEST: script } });
  assert.equal(result.status, 0, result.stderr);
});
