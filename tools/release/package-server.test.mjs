import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { mkdtemp, mkdir, readFile, readdir, rm, stat, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { basename, dirname, join } from 'node:path';
import test from 'node:test';
import { packageServer, serverArchiveName } from './package-server.mjs';

test('names archives for the three supported release targets', () => {
  assert.equal(serverArchiveName('v1.2.3', 'linux', 'x64'), 'bridge-vessel-v1.2.3-linux-x86_64.tar.gz');
  assert.equal(serverArchiveName('v1.2.3-rc.1', 'darwin', 'arm64'), 'bridge-vessel-v1.2.3-rc.1-macos-aarch64.tar.gz');
  assert.equal(serverArchiveName('v1.2.3', 'win32', 'x64'), 'bridge-vessel-v1.2.3-windows-x64.zip');
  assert.throws(() => serverArchiveName('v1/../../escape', 'linux', 'x64'), /safe for filenames/);
  assert.throws(() => serverArchiveName('v1.2.3', 'linux', 'arm64'), /Unsupported/);
});

test('archives two binaries, tracked web assets, installers and notices with a valid checksum', async (t) => {
  const root = await mkdtemp(join(tmpdir(), 'vessel-package-'));
  t.after(() => rm(root, { recursive: true, force: true }));
  const binDir = join(root, 'bin');
  const outputDir = join(root, 'release');
  const suffix = process.platform === 'win32' ? '.exe' : '';
  const fixtures = {
    [`bin/bridge${suffix}`]: 'bridge binary',
    [`bin/vessel-intel${suffix}`]: 'intel binary',
    'static/vessel.html': '<html></html>',
    'static/nested/vessel.css': 'body {}',
    'tools/install-vessel.sh': '#!/usr/bin/env bash\n',
    'tools/install-vessel.ps1': 'Write-Output 1\n',
    'LICENSE': 'license',
    'THIRD_PARTY_NOTICES.md': 'notice',
  };
  const git = (...args) => execFileSync('git', args, { cwd: root, windowsHide: true });
  git('init', '-q');
  for (const [file, data] of Object.entries(fixtures)) {
    const target = join(root, file);
    await mkdir(dirname(target), { recursive: true });
    await writeFile(target, data);
  }
  git('add', '--', 'static');
  await writeFile(join(root, 'static', 'untracked.txt'), 'excluded');

  const archive = await packageServer({ tag: 'v1.2.3', binDir, outputDir, root });
  const found = basename(archive);
  assert.equal(found, serverArchiveName('v1.2.3'));
  assert.deepEqual((await readdir(outputDir)).sort(), [found, 'SHA256SUMS'].sort());
  const sha = createHash('sha256').update(await readFile(archive)).digest('hex');
  assert.equal(await readFile(join(outputDir, 'SHA256SUMS'), 'utf8'), `${sha}  ${found}\n`);

  const extracted = join(root, 'extracted');
  await mkdir(extracted);
  const tar = process.platform === 'win32' ? join(process.env.SystemRoot, 'System32', 'tar.exe') : 'tar';
  execFileSync(tar, ['-xf', archive, '-C', extracted], { windowsHide: true });
  const folder = join(extracted, found.replace(/\.(?:tar\.gz|zip)$/, ''));
  for (const [file, data] of Object.entries(fixtures)) {
    const packagedFile = file.replace(/^(bin|tools)\//, '');
    assert.equal(await readFile(join(folder, packagedFile), 'utf8'), data);
  }
  await assert.rejects(stat(join(folder, 'static', 'untracked.txt')), { code: 'ENOENT' });
  if (process.platform !== 'win32') {
    for (const file of ['bridge', 'vessel-intel', 'install-vessel.sh']) {
      assert.equal((await stat(join(folder, file))).mode & 0o777, 0o755);
    }
  }

  const incomplete = join(root, 'incomplete');
  await mkdir(incomplete);
  await writeFile(join(incomplete, `bridge${suffix}`), 'bridge only');
  const failedOutput = join(root, 'failed');
  await assert.rejects(packageServer({ tag: 'v1.2.3', binDir: incomplete, outputDir: failedOutput, root }),
    /vessel-intel/);
  assert.deepEqual(await readdir(failedOutput), []);
});
