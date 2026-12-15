import { test } from 'node:test';
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';

const script = fileURLToPath(new URL('../../scripts/run-ci-test.ps1', import.meta.url));

test('the Windows job runs the complete Rust workspace with the hosted test runner', () => {
  const ci = readFileSync(new URL('../../.github/workflows/ci.yml', import.meta.url), 'utf8');
  assert.match(ci, /CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUNNER: .*run-ci-test\.ps1/);
  assert.match(ci, /run: cargo test --workspace --locked\s*$/m);
  assert.doesNotMatch(ci, /--skip\b|--exclude\b/);
});

test('the hosted runner preserves argument boundaries and the exit status of the Win32 test', () => {
  const runner = readFileSync(script, 'utf8');
  assert.match(runner, /\.ArgumentList\.Add\(/);
  assert.match(runner, /\$result = \$process\.ExitCode/);
  assert.match(runner, /Write-Host "Win32 test executable exit code: \$result"/);
  assert.match(runner, /exit \$result/);
});

test('the CI test runner refuses local and self-hosted account changes', { skip: process.platform !== 'win32' }, () => {
  // Exercise only the guard, even if it regresses. Windows PowerShell is present on a clean PC.
  const source = readFileSync(script, 'utf8');
  const end = source.indexOf('$program = $args[0]');
  assert.ok(end > 0);
  const guard = source.slice(0, end);
  assert.doesNotMatch(guard, /LocalUser|LocalGroup|Start-Process|::Start\(/i);
  for (const [actions, host, code] of [['false', 'github-hosted', 1], ['true', 'self-hosted', 1], ['true', 'github-hosted', 0]]) {
    const result = spawnSync('powershell.exe', ['-NoProfile', '-NonInteractive', '-Command', guard], {
      encoding: 'utf8', windowsHide: true,
      env: { ...process.env, GITHUB_ACTIONS: actions, AKARI_RUNNER_ENVIRONMENT: host },
    });
    assert.equal(result.status, code, result.stderr);
    if (code) assert.match(result.stderr, /GitHub-hosted Windows/);
  }
});
