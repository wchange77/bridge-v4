'use strict';

const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const { separateTests, verifyReleaseFiles } = require('../cindy/release-files.cjs');

function sample(t) {
  const parent = fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(), 'crush-sample-')));
  t.after(() => fs.rmSync(parent, { recursive: true, force: true }));
  const stage = path.join(parent, 'linux-stage-abcdef');
  const modules = path.join(stage, 'app/node_modules');
  const pkg = path.join(modules, 'ssh2');
  fs.mkdirSync(path.join(pkg, 'lib'), { recursive: true });
  fs.writeFileSync(path.join(pkg, 'lib/index.js'), 'sample module');
  fs.writeFileSync(path.join(pkg, 'LICENSE'), 'sample notice');
  return { parent, stage, modules, pkg };
}

test('keep production SSH implementation and notices, exclude development examples', t => {
  const { stage, modules, pkg } = sample(t);
  fs.mkdirSync(path.join(pkg, 'test/fixtures'), { recursive: true });
  fs.writeFileSync(path.join(pkg, 'test/fixtures/id_rsa'), 'inert example');
  assert.throws(() => verifyReleaseFiles([], path.dirname(modules)), /development/);
  separateTests(stage);
  assert.deepEqual(fs.readdirSync(pkg).sort(), ['LICENSE', 'lib']);
  assert.equal(fs.readFileSync(path.join(pkg, 'lib/index.js'), 'utf8'), 'sample module');
  assert.equal(fs.readFileSync(path.join(stage, 'ssh2-tests/fixtures/id_rsa'), 'utf8'), 'inert example');
  verifyReleaseFiles(['/node_modules/ssh2/lib/index.js'], path.dirname(modules));
});

test('clean dependency already without test data remains unchanged', t => {
  const { stage, modules } = sample(t);
  separateTests(stage);
  verifyReleaseFiles(['/node_modules/ssh2/lib/client.js'], path.dirname(modules));
  assert.equal(fs.existsSync(path.join(stage, 'ssh2-tests')), false);
});

test('reject account files, signing keys and unreviewed credential catalogs', t => {
  const { stage } = sample(t);
  for (const file of ['.env', '.npmrc', 'remote/auth.json', 'data/credentials.json', 'test/private.key',
    'node_modules/other/login.sqlite', '.ssh/config', 'test/local.p12']) {
    assert.throws(() => verifyReleaseFiles([file], stage), /development/);
  }
  const folder = path.join(stage, 'tools/remote-desktop/CindyRemoteCredentials_CindyRemoteCredentials.bundle');
  fs.mkdirSync(folder, {recursive: true});
  fs.writeFileSync(path.join(folder, 'credentials.json'), '{}');
  assert.throws(() => verifyReleaseFiles([], stage, 'mac'), /catalog/);
  assert.throws(() => verifyReleaseFiles([], stage, 'linux'), /development/);
});

test('reject test paths inside the archive or leaked into an unpacked tree', t => {
  const { modules } = sample(t);
  for (const name of ['/node_modules/ssh2/test/example.js', String.raw`\node_modules\SSH2\Test\fixtures\test`,
    '/node_modules/other/node_modules/ssh2/test/fixtures/example', '/node_modules/other/id_ed25519',
    '/node_modules/other/https_key.pem', '/node_modules/other/test/secret.ppk']) {
    assert.throws(() => verifyReleaseFiles([name], path.dirname(modules)), /development/);
  }
  verifyReleaseFiles(['/node_modules/ssh2/lib/test-utils.js'], path.dirname(modules));
});

test('never move fixtures through a substituted dependency directory', t => {
  const { parent, stage, pkg } = sample(t);
  const external = path.join(parent, 'external');
  fs.renameSync(pkg, external);
  fs.mkdirSync(path.join(external, 'test'));
  fs.symlinkSync(external, pkg, process.platform === 'win32' ? 'junction' : 'dir');
  assert.throws(() => separateTests(stage), /directory/);
  assert.equal(fs.existsSync(path.join(external, 'test')), true);
});

test('refuse existing destination and a non-staging tree', t => {
  const { parent, stage, pkg } = sample(t);
  fs.mkdirSync(path.join(pkg, 'test'));
  fs.mkdirSync(path.join(stage, 'ssh2-tests'));
  assert.throws(() => separateTests(stage), /destination/);
  assert.throws(() => separateTests(parent), /stage/);
  assert.equal(fs.existsSync(path.join(pkg, 'test')), true);
});
