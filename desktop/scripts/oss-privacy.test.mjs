import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';
import { privacyRules } from './oss-privacy-check.mjs';
import { auditText, findingKey } from './privacy-rules.mjs';

const url = (scheme, host) => scheme + '://' + host;
const lan = [172, 24, 1, 2].join('.');
const key = ['ghp_', 'f'.repeat(36)].join('');
const path = ['D:', 'Users', 'fixture-only', 'cache'].join('\\');

test('privacy rules identify LAN literals, secret formats, host paths and undeclared links', () => {
  for (const [input, rule] of [
    [lan, 'private-ip'],
    [[100, 127, 0, 1].join('.') + ':5432', 'private-ip'],
    ['[' + ['fd12', '', '1'].join(':') + ']', 'private-ip'],
    [key, 'credential'],
    [url('https', 'user:pass@host.example.invalid'), 'credential'],
    [url('https', 'host.example.invalid/?access%5ftoken=fixture'), 'credential'],
    [path, 'host-path'],
    [url('https', 'unknown.invalid-owner.com/'), 'external-link'],
    [url('https', 'github.com/unknown-owner/repo'), 'external-link'],
  ]) {
    assert(privacyRules(input).has(rule), rule);
  }
  for (const input of [url('https', 'docs.example.org/'), url('https', 'schema.tauri.app/config/2'),
    ['127', '0', '0', '1'].join('.'), ['project', 'file.txt'].join('/')]) assert.equal(privacyRules(input).size, 0);

  const file = 'tests/fixture.txt';
  const allowed = { 'private-ip': { [findingKey(file, lan, 'private-ip')]: 1 } };
  assert.deepEqual(auditText(file, lan, privacyRules, new Map(), allowed), []);
  assert.deepEqual(auditText(file, lan + '\n' + lan, privacyRules, new Map(), allowed),
    [{ file, line: 2, rule: 'private-ip' }]);
  assert.equal(auditText(file, lan + ':9999', privacyRules, new Map(), allowed).length, 1);
});

test('the repository privacy gate returns JSON and never emits matching values', t => {
  const dir = mkdtempSync(join(tmpdir(), 'bridge-oss-audit-'));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const options = { cwd: dir, encoding: 'utf8', windowsHide: true, timeout: 15_000 };
  const init = spawnSync('git', ['init', '-q'], options);
  assert.equal(init.status, 0, init.stderr);
  const command = fileURLToPath(new URL('./oss-privacy-check.mjs', import.meta.url));
  const run = () => spawnSync(process.execPath, [command], options);
  const write = (name, content) => writeFileSync(join(dir, name), content);
  write('.gitignore', 'ignored-private.txt\n');
  write('ignored-private.txt', key);
  write('safe.md', url('https', 'docs.example.invalid/'));
  const clean = run();
  assert.equal(clean.status, 0, clean.stderr);
  assert.deepEqual(JSON.parse(clean.stdout).findings, []);

  write('unsafe.txt', [lan, key, path, url('https', 'outside.invalid-owner.com')].join('\n'));
  write('.env', key);
  const failure = run();
  assert.equal(failure.status, 1, failure.stderr);
  assert.equal(failure.stderr, '');
  const report = JSON.parse(failure.stdout);
  assert.equal(report.passed, false);
  assert.deepEqual(report.findings.filter(item => item.file === 'unsafe.txt').map(item => item.rule),
    ['private-ip', 'credential', 'host-path', 'external-link']);
  assert(report.findings.some(item => item.rule === 'sensitive-file' && item.file === '<withheld>'));
  for (const privateValue of [lan, key, 'fixture-only', 'outside.invalid-owner.com']) {
    assert(!failure.stdout.includes(privateValue));
  }
});
