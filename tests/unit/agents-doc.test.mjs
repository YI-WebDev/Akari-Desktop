import { test } from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import { execFileSync } from 'node:child_process';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

// Keeps the development docs honest: AGENTS.md is the one source of the rules, the paths and links the docs
// name exist, and every debt ID the code or docs cite is in the debt ledger (docs/quality/TECHNICAL-DEBT.md).

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '../..');
const read = (rel) => fs.readFileSync(path.join(ROOT, rel), 'utf8');

function repositoryFiles(dirs) {
  const files = execFileSync('git', ['ls-files', '-z', '--cached', '--others', '--exclude-standard', '--', ...dirs],
    { cwd: ROOT, encoding: 'utf8' });
  return files.split('\0').filter((rel) => rel && fs.lstatSync(path.join(ROOT, rel), { throwIfNoEntry: false })?.isFile());
}

function markdownFiles() {
  return ['AGENTS.md', 'CLAUDE.md', 'CONTRIBUTING.md', ...repositoryFiles(['docs']).filter((p) => p.endsWith('.md'))];
}

function trackedText(dirs) {
  return repositoryFiles(dirs).filter((p) => !p.includes('/fixtures/') && /\.(m?js|json|ya?ml|rs|ps1)$/.test(p));
}

test('CLAUDE.md points to AGENTS.md and does not copy its rules', () => {
  const claude = read('CLAUDE.md');
  assert.match(claude, /\(AGENTS\.md\)/);
  assert.ok(claude.split('\n').length < 10, 'CLAUDE.md stays a pointer');
  for (const heading of read('AGENTS.md').match(/^## .+$/gm)) assert.ok(!claude.includes(heading), `${heading} copied into CLAUDE.md`);
});

test('AGENTS.md has the required sections', () => {
  const agents = read('AGENTS.md');
  for (const h of ['絶対に守ること', '承認が必要な変更', '作業手順（12 ステップ）', '正本の場所', 'Akari への影響', 'コマンド', '引き継ぎ']) {
    assert.ok(agents.includes(h), h);
  }
  const steps = agents.split('## 4.')[1].split('\n## ')[0].match(/^\d+\. /gm);
  assert.equal(steps.length, 12);
});

test('documentation checks follow the repository file list, excluding ignored notes', () => {
  const docs = markdownFiles();
  assert.ok(docs.includes('docs/quality/PROGRESS.md'));
  assert.ok(docs.includes('docs/architecture/API-CONTRACTS.md'));
  assert.ok(!docs.some((p) => /^docs\/[^/]+\.md$/.test(p)), 'ignored working notes are private');
});

test('repository paths named in the docs exist', () => {
  const missing = [];
  const roots = /^(desktop|scripts|tests|src-tauri|crates|docs|\.github)\//;
  for (const file of markdownFiles()) {
    for (const [, p] of read(file).matchAll(/`([^`\s]+)`/g)) {
      const clean = p.replace(/[#:].*$/, '').replace(/\/$/, '');
      if (!roots.test(clean) || /[*<>{}]/.test(clean)) continue;
      if (!fs.existsSync(path.join(ROOT, clean))) missing.push(`${file}: ${p}`);
    }
    for (const [, link] of read(file).matchAll(/\]\(([^)#\s]+)(#[^)]*)?\)/g)) {
      if (/^[a-z]+:/.test(link)) continue;
      if (!fs.existsSync(path.resolve(path.dirname(path.join(ROOT, file)), link))) missing.push(`${file}: link ${link}`);
    }
  }
  assert.deepEqual(missing, []);
});

test('every debt ID cited in code or docs is in the debt ledger', () => {
  const ledger = read('docs/quality/TECHNICAL-DEBT.md');
  const known = new Set([...ledger.matchAll(/^\|\s*(D-[A-Z]+-\d+)\s*\|/gm)].map((m) => m[1]));
  assert.ok(known.size > 0);
  const cited = new Map();
  for (const file of [...markdownFiles(), ...trackedText(['src-tauri/src', 'crates', 'desktop', 'scripts', 'tests', '.github']), '.gitignore']) {
    for (const [id] of read(file).matchAll(/\bD-[A-Z]+-\d+\b/g)) if (!cited.has(id)) cited.set(id, file);
  }
  const unknown = [...cited].filter(([id]) => !known.has(id)).map(([id, file]) => `${id} (${file})`);
  assert.deepEqual(unknown, []);
});
