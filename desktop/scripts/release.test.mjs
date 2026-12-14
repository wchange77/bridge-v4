import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { mkdtempSync, readdirSync, rmdirSync, unlinkSync, writeFileSync } from 'node:fs';
import { createServer } from 'node:net';
import { tmpdir } from 'node:os';
import { join, win32 } from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';
import { releaseError } from './release-diagnostics.mjs';
import { checkUnixMode, checkWindowsAcl } from './verify-personal-lock.mjs';
import { validateMsiTables, verifyArtifacts } from './release-artifacts.mjs';
import { auditDesktopSource, windowsFrontendPath } from './release-preflight.mjs';
import { license } from './license-sbom.mjs';

const script = name => fileURLToPath(new URL(name, import.meta.url));
const run = (command, args) => spawnSync(command, args, { encoding: 'utf8', timeout: 15_000, windowsHide: true });
const node = (name, ...args) => run(process.execPath, [script(name), ...args]);
const sha = bytes => createHash('sha256').update(bytes).digest('hex');

function fixture(t, installers) {
  const dir = mkdtempSync(join(tmpdir(), 'bridge release 路径 '));
  t.after(() => {
    for (const name of readdirSync(dir)) unlinkSync(join(dir, name));
    rmdirSync(dir);
  });
  const content = Object.fromEntries(installers.map((name, i) => [name, 'installer fixture ' + i]));
  for (const [name, bytes] of Object.entries(content)) writeFileSync(join(dir, name), bytes);
  const sums = Object.entries(content).map(([name, bytes]) => sha(bytes) + '  ' + name).join('\n') + '\n';
  writeFileSync(join(dir, 'SHA256SUMS'), sums);
  return { dir, content, sums };
}

function expectFailure(result, operation, reason) {
  assert.equal(result.status, 1, result.stderr);
  assert.equal(result.stderr.trim().split(/\r?\n/).length, 1, result.stderr);
  assert.match(result.stderr, reason);
  assert.match(result.stderr, /\| Fix:/);
  const evidence = JSON.parse(result.stdout);
  assert.equal(evidence.passed, false);
  assert.equal(evidence.operation, operation);
  assert.deepEqual(evidence.errors, [result.stderr.trim()]);
}

test('Windows release embeds the frontend from a relative directory and refuses a drive URL', () => {
  const root = win32.join('D:/', 'workspace', 'bridge', 'desktop', 'src-tauri');
  assert.equal(windowsFrontendPath(root, win32.join('D:/', 'workspace', 'out', 'bridge-frontend-dist')), '../../../out/bridge-frontend-dist');
  assert.throws(() => windowsFrontendPath(root, win32.join('F:/', 'out', 'bridge-frontend-dist')), /same drive/);
});

test('an installer set from each native platform yields verified checksums', async t => {
  for (const [platform, names] of [
    ['win32', ['Bridge_0.1.0_x64_en-US.msi', 'Bridge_0.1.0_x64-setup.exe']],
    ['linux', ['Bridge_0.1.0_amd64.deb']],
    ['darwin', ['Bridge_0.1.0_aarch64.dmg']],
  ]) {
    const { dir, content, sums } = fixture(t, names);
    const report = await verifyArtifacts(dir);
    assert.equal(report.platform, platform);
    assert.equal(report.directory, dir);
    assert.equal(report.manifest_sha256, sha(sums));
    assert.deepEqual(report.artifacts, names.map(name => ({
      name, bytes: Buffer.byteLength(content[name]), sha256: sha(content[name]),
    })));
  }
});

test('corrupt acceptance degrades while installer SHA-256 remains mandatory', t => {
  const name = 'Bridge_0.1.0_amd64.deb';
  const { dir, sums } = fixture(t, [name]);
  writeFileSync(join(dir, 'acceptance.json'), '{bad json');
  const result = node('release-artifacts.mjs', '--verify', dir);
  assert.equal(result.status, 0, result.stderr);
  const report = JSON.parse(result.stdout);
  assert.equal(report.passed, true);
  assert.equal(report.manifest_sha256, sha(sums));
  assert.deepEqual(report.acceptance, { status: 'unavailable', message: '验收状态不可用' });
  writeFileSync(join(dir, name), 'changed');
  expectFailure(node('release-artifacts.mjs', '--verify', dir), 'verify', /SHA-256 mismatch/);
});

test('verification rejects a partial pair, a corrupt artifact and undeclared installers', t => {
  const names = ['Bridge_0.1.0_x64_en-US.msi', 'Bridge_0.1.0_x64-setup.exe'];
  for (const name of names) {
    const partial = fixture(t, [name]);
    expectFailure(node('release-artifacts.mjs', '--verify', partial.dir), 'verify', /both one \.msi and one \.exe/);
  }
  const corrupt = fixture(t, names);
  writeFileSync(join(corrupt.dir, names[0]), 'corrupted');
  expectFailure(node('release-artifacts.mjs', '--verify', corrupt.dir), 'verify', /SHA-256 mismatch/);
  const extra = fixture(t, names);
  writeFileSync(join(extra.dir, 'Cage-installer.exe'), 'undeclared');
  expectFailure(node('release-artifacts.mjs', '--verify', extra.dir), 'verify', /disagree/);
  const loose = fixture(t, names);
  writeFileSync(join(loose.dir, 'undeclared.txt'), 'same directory');
  expectFailure(node('release-artifacts.mjs', '--verify', loose.dir), 'verify', /Unexpected file/);

  const manifest = fixture(t, names);
  for (const corrupt of [
    'invalid hash\n',
    manifest.sums + manifest.sums,
    manifest.sums.replace('Bridge_', '../Bridge_'),
    manifest.sums.replace('Bridge_', '..\\Bridge_'),
    manifest.sums.replace('Bridge_', 'C:\\Bridge_'),
  ]) {
    writeFileSync(join(manifest.dir, 'SHA256SUMS'), corrupt);
    expectFailure(node('release-artifacts.mjs', '--verify', manifest.dir), 'verify', /Invalid or repeated entry/);
  }
});

test('GPL-family variants fail the same license gate used by package audit', () => {
  for (const value of ['GPL-3.0-only', 'LGPL-2.1-or-later', 'MIT OR AGPL-3.0-only']) {
    assert.throws(() => license('fixture', value), /GPL-family/);
  }
  assert.equal(license('fixture', 'MIT OR Apache-2.0'), 'MIT OR Apache-2.0');
});

test('MSI table verification checks product, version, payload, and embedded streams', () => {
  const binaries = [
    'WixUIWixca', 'WixUI_Bmp_Banner', 'WixUI_Bmp_Dialog', 'WixUI_Bmp_New',
    'WixUI_Bmp_Up', 'WixUI_Ico_Exclam', 'WixUI_Ico_Info',
  ];
  const table = {
    product: 'Bridge', version: '0.1.0', cabinets: ['#app.cab'],
    files: ['x.exe|bridge-v4-desktop.exe', 'cell-runner.exe'], binaries,
    streams: ['\u0005SummaryInformation', 'app.cab', 'Icon.ProductIcon', ...binaries.map(name => 'Binary.' + name)],
  };
  assert.deepEqual(validateMsiTables(table, '0.1.0').payload, ['bridge-v4-desktop.exe', 'cell-runner.exe']);
  assert.throws(() => validateMsiTables({ ...table, product: 'Other' }, '0.1.0'), /ProductName/);
  assert.throws(() => validateMsiTables(table, '0.2.0'), /ProductVersion/);
  assert.throws(() => validateMsiTables({ ...table, files: [...table.files, 'extra.dll'] }, '0.1.0'), /payload files/);
  assert.throws(() => validateMsiTables({ ...table, streams: [...table.streams, 'other.cab'] }, '0.1.0'), /unexpected streams/);
});

test('host diagnosis reports invalid proxy data without reflecting it', () => {
  const hidden = 'local-credential-like-fixture@host:9191';
  const result = spawnSync(process.execPath, [script('diagnose-host.mjs')], {
    encoding: 'utf8', windowsHide: true, timeout: 15_000,
    env: { ...process.env, BRIDGE_DIAG_PROXY_PORT: hidden },
  });
  assert.equal(result.status, 1, result.stderr);
  const report = JSON.parse(result.stdout);
  assert.equal(report.proxy.status, 'invalid_port');
  assert.equal(report.loopback.status, 'reachable');
  assert.doesNotMatch(result.stdout, /credential-like-fixture|S-1-5-|personal\.lock/i);
});

test('host diagnosis describes missing optional model and network services without probing them', () => {
  const env = { ...process.env };
  for (const key of ['BRIDGE_BRAIN_URL', 'BRIDGE_AGENTD_URL', 'BRIDGE_DESKTOP_STATE_DIR', 'BRIDGE_DIAG_PROXY_PORT']) delete env[key];
  const result = spawnSync(process.execPath, [script('diagnose-host.mjs')], {
    encoding: 'utf8', windowsHide: true, timeout: 15_000, env,
  });
  const report = JSON.parse(result.stdout);
  for (const item of [report.brain, report.agentd, report.proxy]) assert.equal(item.status, 'not_configured');
  assert.match(report.brain.message, /offline/i);
  assert.match(report.agentd.message, /optional/i);
});

test('desktop source audit rejects new LAN, loopback and model endpoint literals', () => {
  const lan = [100, 65, 10, 20].join('.');
  assert.throws(() => auditDesktopSource('src-tauri/tests/added.rs', 'const IP = "' + lan + '";'), /private-ip/);
  assert.throws(() => auditDesktopSource('src/added.test.ts', '/* [' + 'fd00' + '::a] */'), /private-ip/);
  assert.throws(() => auditDesktopSource('src/added.ts', 'const HOST = "' + [127, 0, 0, 1].join('.') + '";'), /loopback-ip/);
  assert.throws(() => auditDesktopSource('src-tauri/src/brain.rs', '"https' + '://example.invalid/decide"'), /Review URL literals/);
  assert.deepEqual(auditDesktopSource('src-tauri/src/brain.rs', 'let endpoint = config.local_llm_url;'), []);
});

test('host diagnosis tests a local proxy listener by TCP without a request body', async () => {
  const proxy = createServer(socket => socket.destroy());
  await new Promise((resolve, reject) => {
    proxy.once('error', reject);
    proxy.listen(0, '127.0.0.1', resolve);
  });
  try {
    const result = spawnSync(process.execPath, [script('diagnose-host.mjs')], {
      encoding: 'utf8', windowsHide: true, timeout: 15_000,
      env: { ...process.env, BRIDGE_DIAG_PROXY_PORT: String(proxy.address().port) },
    });
    assert.equal(JSON.parse(result.stdout).proxy.status, 'reachable');
  } finally {
    await new Promise(resolve => proxy.close(resolve));
  }
});

test('only a genuine metadata sidecar for a declared artifact is ignored', t => {
  const name = 'Bridge_0.1.0_amd64.deb';
  const { dir } = fixture(t, [name]);
  const header = Buffer.alloc(26);
  header.writeUInt32BE(0x00051607, 0);
  header.writeUInt32BE(0x00020000, 4);
  const path = join(dir, '._' + name);
  writeFileSync(path, header);
  const result = node('release-artifacts.mjs', '--verify', dir);
  assert.equal(result.status, 0, result.stderr);
  assert.equal(JSON.parse(result.stdout).artifacts.length, 1);
  writeFileSync(path, 'fake installer');
  expectFailure(node('release-artifacts.mjs', '--verify', dir), 'verify', /disagree/);
});

test('argument failures print one diagnosis and a machine-readable failure', () => {
  expectFailure(node('release-preflight.mjs', '--offline', '--offline'), 'preflight', /Unrecognized or repeated/);
  expectFailure(node('release-artifacts.mjs', '--output', '--verify'), 'build', /Unrecognized or repeated/);
  expectFailure(node('verify-personal-lock.mjs', '--path', 'relative/personal.lock'), 'personal-lock', /absolute path/);
  const message = releaseError('Locked dependency audit', 'Cargo metadata failed\nerror: missing cache entry\nnote: diagnostic details',
    'Populate the locked cache.').message;
  assert.match(message, /error: missing cache entry/);
  assert.doesNotMatch(message, /\n/);
});

test('the host launcher preserves the requested verify directory and exit code', t => {
  const { dir } = fixture(t, ['Bridge_0.1.0_amd64.deb']);
  const call = target => process.platform === 'win32'
    ? run('powershell.exe', ['-NoProfile', '-NonInteractive', '-ExecutionPolicy', 'Bypass', '-File', script('build-release.ps1'), '-VerifyDirectory', target])
    : run('bash', [script('build-release.sh'), '--verify', target]);
  const result = call(dir);
  assert.equal(result.status, 0, result.stderr);
  assert.equal(JSON.parse(result.stdout).directory, dir);
  const missing = call(join(dir, 'missing'));
  assert.equal(missing.status, 1, missing.stderr);
  assert.equal(JSON.parse(missing.stdout).passed, false);
});

function aclFixture(sid) {
  const rule = (identity, mask, flags) => ({ sid: identity, type: 'AccessAllowed', mask, flags });
  const acl = (rights, flags) => ({
    reparse: false, protected: true, owner: 'S-1-5-32-544',
    entries: [
      rule('S-1-5-18', 0x1f01ff, flags),
      rule('S-1-5-32-544', 0x1f01ff, flags),
      rule(sid, rights, 0),
    ],
  });
  return { directory: acl(0x1200a9, 3), file: acl(0x12019f, 0) };
}

test('Windows lock policy rejects inheritance, elevated user rights, foreign owners and reparse points', () => {
  const sid = 'S-1-5-21-1234-2345-3456-1001';
  checkWindowsAcl(aclFixture(sid), sid);
  for (const [mutate, reason] of [
    [acl => { acl.directory.protected = false; }, /inherits/],
    [acl => { acl.file.entries[2].mask |= 0x10000; }, /excessive rights/],
    [acl => { acl.directory.entries[2].flags = 16; }, /excessive rights/],
    [acl => { acl.file.owner = sid; }, /owner/],
    [acl => { acl.file.reparse = true; }, /reparse point/],
    [acl => { acl.file.entries[2].sid = 'S-1-1-0'; }, /excessive rights/],
  ]) {
    const acl = aclFixture(sid);
    mutate(acl);
    assert.throws(() => checkWindowsAcl(acl, sid), reason);
  }
});

test('Unix lock policy requires a root-owned directory and private single-link user file', () => {
  const directory = { uid: 0, gid: 0, mode: 0o40755 };
  const file = { uid: 1001, gid: 1001, mode: 0o100600, nlink: 1 };
  checkUnixMode(directory, file, 1001);
  assert.throws(() => checkUnixMode({ ...directory, uid: 1001 }, file, 1001), /owned by root/);
  assert.throws(() => checkUnixMode({ ...directory, mode: 0o40777 }, file, 1001), /0755/);
  assert.throws(() => checkUnixMode(directory, { ...file, mode: 0o100640 }, 1001), /0600/);
  assert.throws(() => checkUnixMode(directory, { ...file, uid: 1002 }, 1001), /file owner/);
  assert.throws(() => checkUnixMode(directory, { ...file, nlink: 2 }, 1001), /hard link/);
});
