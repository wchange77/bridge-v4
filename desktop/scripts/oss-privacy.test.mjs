import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { mkdirSync, mkdtempSync, readFileSync, rmSync, symlinkSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';
import { privacyRules } from './oss-privacy-check.mjs';
import { auditText, findingKey } from './privacy-rules.mjs';

const url = (scheme, host) => scheme + '://' + host;
const lan = [172, 24, 1, 2].join('.');
const key = ['ghp_', 'f'.repeat(36)].join('');
const path = ['D:', 'Users', 'fixture-only', 'cache'].join('\\');
const repoRoot = fileURLToPath(new URL('../../', import.meta.url));
const auditedPng = readFileSync(join(repoRoot, 'desktop/src-tauri/icons/icon.png'));
const auditedIco = readFileSync(join(repoRoot, 'desktop/src-tauri/icons/icon.ico'));

function utf16be(text) {
  const buf = Buffer.from(text, 'utf16le');
  buf.swap16();
  return buf;
}

function initGitRepo(t) {
  const dir = mkdtempSync(join(tmpdir(), 'bridge-oss-audit-'));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const options = { cwd: dir, encoding: 'utf8', windowsHide: true, timeout: 15_000 };
  const git = (...args) => {
    const res = spawnSync('git', args, options);
    assert.equal(res.status, 0, `${args.join(' ')}: ${res.stderr}`);
    return res.stdout;
  };
  git('init', '-q');
  git('config', 'user.name', 'tester');
  git('config', 'user.email', 'tester@example.invalid');
  const command = fileURLToPath(new URL('./oss-privacy-check.mjs', import.meta.url));
  const run = (...args) => spawnSync(process.execPath, [command, ...args], options);
  const write = (name, content) => {
    const target = join(dir, name);
    mkdirSync(dirname(target), { recursive: true });
    writeFileSync(target, content);
  };
  return { dir, git, run, write };
}

test('privacy rules identify LAN literals, secret formats, host paths and undeclared links', () => {
  for (const [input, rule] of [
    [lan, 'private-ip'],
    [lan + '.', 'private-ip'],
    ['curl ' + lan + '.nip.io', 'private-ip'],
    [[100, 127, 0, 1].join('.') + ':5432', 'private-ip'],
    ['[' + ['fd12', '', '1'].join(':') + ']', 'private-ip'],
    [key, 'credential'],
    [['-----BEGIN ', 'ENCRYPTED ', 'PRIVATE KEY-----'].join(''), 'credential'],
    [['-----BEGIN ', 'PGP ', 'PRIVATE KEY BLOCK-----'].join(''), 'credential'],
    [['Bearer ', 'a'.repeat(20)].join(''), 'credential'],
    [['Basic ', 'A'.repeat(20)].join(''), 'credential'],
    [['Authorization', ': ', 'Token ', 'x'.repeat(16)].join(''), 'credential'],
    [['Authorization', ': Digest username="alice", realm="api", response="', 'd'.repeat(24), '"'].join(''), 'credential'],
    [['Cookie', ': sid=', 'y'.repeat(16)].join(''), 'credential'],
    [['Cookie', ': theme=dark; lang=en; session=', 'y'.repeat(16)].join(''), 'credential'],
    [['Cookie', ': theme=dark; sid=', 'abc!def$ghi:jkl|mno'].join(''), 'credential'],
    [['Set-Cookie', ': pref=1; sid="', 'z'.repeat(16), '"; Path=/'].join(''), 'credential'],
    [['rk_live_', 'k'.repeat(20)].join(''), 'credential'],
    [['sq0atp-', 'q'.repeat(20)].join(''), 'credential'],
    [['AIza', 'g'.repeat(20)].join(''), 'credential'],
    [['bvl_', 'v'.repeat(20)].join(''), 'credential'],
    [['SG.', 'a'.repeat(18), '.', 'b'.repeat(18)].join(''), 'credential'],
    [['eyJ', 'a'.repeat(12), '.eyJ', 'b'.repeat(12), '.', 'c'.repeat(10)].join(''), 'credential'],
    [['AKIA', '1'.repeat(16)].join(''), 'credential'],
    [['api_key', ' = "', 'm'.repeat(16), '"'].join(''), 'credential'],
    [['password', ' = "', 'P@ss!w0rd#', '2026$%'].join('') + '"', 'credential'],
    [['password', ' = "', 'correct horse ', 'battery staple"'].join(''), 'credential'],
    [['password', ' = "', 'pass \\"quoted\\" ', '12345"'].join(''), 'credential'],
    [['client_secret', ": '", 'x!y@z#1$2%', '3^4&5*'].join('') + "'", 'credential'],
    [['password', ': ', 'n'.repeat(16)].join(''), 'credential'],
    [['token=device_token,', 'password=', 'supersecret1234'].join(''), 'credential'],
    [url('https', 'user:pass@host.example.invalid'), 'credential'],
    [url('https', 'host.example.invalid/?access%5ftoken=fixture'), 'credential'],
    [path, 'host-path'],
    [url('https', 'unknown.invalid-owner.com/'), 'external-link'],
    [url('https', 'github.com/unknown-owner/repo'), 'external-link'],
  ]) {
    assert(privacyRules(input).has(rule), `${rule}: ${input.slice(0, 12)}`);
  }
  for (const input of [
    url('https', 'docs.example.org/'),
    url('https', 'schema.tauri.app/config/2'),
    ['127', '0', '0', '1'].join('.'),
    ['project', 'file.txt'].join('/'),
    'password = short',
    'authorization: Option<u64>,',
    'token: random_token::<32>()?,',
    'memberToken: member.value,',
    'Authorization: `Bearer ${token}`,',
    'token: "{device_token}",',
    'Cookie: theme=dark; lang=en',
    'Set-Cookie: pref=1; Expires=Wed, 21 Oct 2026 07:28:00 GMT; Path=/api/v1/projects/demo',
    'Cookie: ' + 'a=1; '.repeat(2000),
  ]) {
    assert.equal(privacyRules(input).size, 0, `unexpected match: ${input.slice(0, 60)}`);
  }

  const file = 'tests/fixture.txt';
  const allowed = { 'private-ip': { [findingKey(file, lan, 'private-ip')]: 1 } };
  assert.deepEqual(auditText(file, lan, privacyRules, new Map(), allowed), []);
  assert.deepEqual(auditText(file, lan + '\n' + lan, privacyRules, new Map(), allowed),
    [{ file, line: 2, rule: 'private-ip' }]);
  assert.equal(auditText(file, lan + ':9999', privacyRules, new Map(), allowed).length, 1);
});

test('the repository privacy gate returns JSON and never emits matching values', t => {
  const { run, write } = initGitRepo(t);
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

test('privacy gate catches NUL-smuggled, UTF-16, spoofed, tampered and unapproved binary files while exempting audited digests', t => {
  const { run, write } = initGitRepo(t);
  write('desktop/src-tauri/icons/icon.png', auditedPng);
  write('desktop/src-tauri/icons/icon.ico', auditedIco);
  const approvedOnly = run();
  assert.equal(approvedOnly.status, 0, approvedOnly.stdout + approvedOnly.stderr);
  assert.deepEqual(JSON.parse(approvedOnly.stdout).findings, []);

  const bearer = ['Bearer ', 'b'.repeat(24)].join('');
  // Same audited bytes at an unapproved path must fail.
  write('moved/icon.png', auditedPng);
  // Truncated PNG (valid magic header) must fail.
  write('truncated.png', auditedPng.subarray(0, 64));
  // Valid PNG with appended metadata containing a secret must fail and not echo the secret.
  write('metadata-leak.png', Buffer.concat([auditedPng, Buffer.from(`tEXtComment\0${key}`)]));
  write('smuggled.txt', Buffer.concat([Buffer.from('safe'), Buffer.from([0]), Buffer.from('\n' + key)]));
  write('interleaved.dat', Buffer.from([...key].join('\0'), 'latin1'));
  write('notes-le.txt', Buffer.concat([Buffer.from([0xff, 0xfe]), Buffer.from(`${lan}\n${key}\n`, 'utf16le')]));
  write('notes-be.txt', Buffer.concat([Buffer.from([0xfe, 0xff]), utf16be(`${bearer}\n`)]));
  write('notes-nobom.txt', Buffer.from(`clean line\n${key}\n`, 'utf16le'));
  // Mixed-encoding file: valid UTF-16LE BOM + header followed by raw ASCII secret bytes (even length).
  const rawAsciiChunk = Buffer.from(`\n${key}\n`, 'ascii');
  assert.equal(rawAsciiChunk.length % 2, 0);
  write('mixed-u16.txt', Buffer.concat([Buffer.from([0xff, 0xfe]), Buffer.from('clean header\n', 'utf16le'), rawAsciiChunk]));
  write('fake.png', Buffer.from(`not a png\n${key}\n`, 'utf8'));
  write('fake-u16.png', Buffer.concat([Buffer.from([0xff, 0xfe]), Buffer.from(lan, 'utf16le')]));
  write('raw.bin', Buffer.from([0x01, 0x02, 0x00, 0x03, 0x04]));

  const failure = run();
  assert.equal(failure.status, 1, failure.stderr);
  const report = JSON.parse(failure.stdout);
  const rulesFor = file => report.findings.filter(item => item.file === file).map(item => item.rule);

  assert.deepEqual(rulesFor('desktop/src-tauri/icons/icon.png'), []);
  assert.deepEqual(rulesFor('desktop/src-tauri/icons/icon.ico'), []);
  assert.deepEqual(rulesFor('moved/icon.png'), ['unapproved-binary']);
  assert.deepEqual(rulesFor('truncated.png'), ['unapproved-binary']);
  assert(rulesFor('metadata-leak.png').includes('credential'));
  assert(rulesFor('metadata-leak.png').includes('unapproved-binary'));
  assert(rulesFor('smuggled.txt').includes('credential'));
  assert(rulesFor('smuggled.txt').includes('unapproved-binary'));
  assert(rulesFor('interleaved.dat').includes('credential'));
  assert(rulesFor('interleaved.dat').includes('unapproved-binary'));
  assert.deepEqual(rulesFor('notes-le.txt'), ['private-ip', 'credential']);
  assert.deepEqual(rulesFor('notes-be.txt'), ['credential']);
  assert.deepEqual(rulesFor('notes-nobom.txt'), ['credential']);
  assert(rulesFor('mixed-u16.txt').includes('credential'));
  assert.deepEqual(rulesFor('fake.png'), ['credential', 'unapproved-binary']);
  assert.deepEqual(rulesFor('fake-u16.png'), ['private-ip', 'unapproved-binary']);
  assert.deepEqual(rulesFor('raw.bin'), ['unapproved-binary']);
  for (const privateValue of [lan, key, bearer]) {
    assert(!failure.stdout.includes(privateValue));
  }
});

test('privacy gate scans committed HEAD and staged index Git objects directly even if working tree is overwritten', t => {
  const { dir, git, run, write } = initGitRepo(t);
  write('desktop/src-tauri/icons/icon.png', auditedPng);
  write('secret.txt', key + '\n');
  git('add', 'desktop/src-tauri/icons/icon.png', 'secret.txt');
  git('commit', '-q', '-m', 'commit secret');

  // Local git replace of the secret blob with a clean blob must NOT bypass scanning.
  write('clean-tmp.txt', 'clean\n');
  const cleanOid = git('hash-object', '-w', 'clean-tmp.txt').trim();
  rmSync(join(dir, 'clean-tmp.txt'));
  const secretOid = git('rev-parse', 'HEAD:secret.txt').trim();
  git('replace', secretOid, cleanOid);

  // Overwrite working tree copy with clean text without staging/committing.
  write('secret.txt', 'clean\n');
  for (const args of [[], ['--rev', 'HEAD'], ['--staged']]) {
    const res = run(...args);
    assert.equal(res.status, 1, `expected failure for ${args.join(' ') || 'default'}`);
    const report = JSON.parse(res.stdout);
    assert(report.findings.some(item => item.file === 'secret.txt' && item.rule === 'credential'));
    assert(!res.stdout.includes(key));
  }
  git('replace', '-d', secretOid);

  // Commit the clean version; now HEAD, staged, and default are all clean.
  git('add', 'secret.txt');
  git('commit', '-q', '-m', 'clean secret');
  for (const args of [[], ['--rev', 'HEAD'], ['--staged']]) {
    const res = run(...args);
    assert.equal(res.status, 0, res.stdout + res.stderr);
    assert.deepEqual(JSON.parse(res.stdout).findings, []);
  }

  // Stage a secret in the index, then overwrite working tree copy to clean.
  const bearer = ['Bearer ', 'c'.repeat(24)].join('');
  write('staged.txt', bearer + '\n');
  git('add', 'staged.txt');
  write('staged.txt', 'clean\n');

  const headClean = run('--rev', 'HEAD');
  assert.equal(headClean.status, 0, headClean.stdout);
  for (const args of [[], ['--staged']]) {
    const res = run(...args);
    assert.equal(res.status, 1, `expected failure for ${args.join(' ') || 'default'}`);
    const report = JSON.parse(res.stdout);
    assert(report.findings.some(item => item.file === 'staged.txt' && item.rule === 'credential'));
    assert(!res.stdout.includes(bearer));
  }

  // Invalid CLI flags and missing refs fail closed.
  const badArg = run('--rev', '-bad');
  assert.equal(badArg.status, 1);
  assert.equal(JSON.parse(badArg.stdout).findings[0].rule, 'invalid-arguments');
  const missingRef = run('--rev', 'refs/heads/does-not-exist');
  assert.equal(missingRef.status, 1);
  assert.equal(JSON.parse(missingRef.stdout).findings[0].rule, 'repository-unavailable');
});

test('privacy gate catches staged mode change to symlink with identical blob OID and fails closed on corrupt HEAD', t => {
  const { dir, git, run, write } = initGitRepo(t);
  write('safe.md', 'clean\n');
  // Regular file content matches the symlink target string so Git assigns the exact same blob OID.
  write('link.txt', 'safe.md');
  git('add', 'safe.md', 'link.txt');
  git('commit', '-q', '-m', 'regular file');
  assert.equal(run().status, 0);

  if (process.platform !== 'win32') {
    rmSync(join(dir, 'link.txt'));
    symlinkSync('safe.md', join(dir, 'link.txt'));
    git('add', 'link.txt');
    // Restore regular file on disk so only the index has mode 120000 with the same OID as HEAD.
    rmSync(join(dir, 'link.txt'));
    write('link.txt', 'safe.md');
    for (const args of [[], ['--staged']]) {
      const res = run(...args);
      assert.equal(res.status, 1, `expected symlink failure for ${args.join(' ') || 'default'}`);
      const report = JSON.parse(res.stdout);
      assert(report.findings.some(item => item.file === 'link.txt' && item.rule === 'unscannable-file'));
    }
    git('checkout', '--', 'link.txt');
    git('reset', '-q', 'HEAD', 'link.txt');
  }

  // Corrupt the committed HEAD tree object: default mode must fail closed instead of treating repo as empty.
  const treeOid = git('rev-parse', 'HEAD^{tree}').trim();
  const objPath = join(dir, '.git', 'objects', treeOid.slice(0, 2), treeOid.slice(2));
  rmSync(objPath, { force: true });
  const corrupt = run();
  assert.equal(corrupt.status, 1);
  assert.equal(JSON.parse(corrupt.stdout).findings[0].rule, 'repository-unavailable');
});
