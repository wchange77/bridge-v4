'use strict';
const {test} = require('node:test');
const assert = require('node:assert/strict');
const {resourcesFor, matchesPlatform, verifyShellLinks, verifyShellBinaries} = require('../cindy/platform-runtime.cjs');
const platforms = ['linux', 'mac', 'win'];

test('shell links must resolve inside the portable application', {skip:process.platform === 'win32'}, t => {
  const fs = require('node:fs'), path = require('node:path');
  const tmp = fs.mkdtempSync(path.join(require('node:os').tmpdir(),'crush-shell-'));
  t.after(() => fs.rmSync(tmp, {recursive:true, force:true}));
  const root = path.join(tmp,'shell');
  fs.mkdirSync(path.join(root,'nested'), {recursive:true});
  fs.writeFileSync(path.join(root,'file'),'sample');
  fs.writeFileSync(path.join(tmp,'elsewhere'),'outside');
  const alias = path.join(root,'nested','alias');
  fs.symlinkSync('../file',alias);
  assert.equal(verifyShellLinks(root),1);
  for (const target of ['missing', '../../elsewhere', path.join(root,'file'), 'C:\\build\\file', 'alias']) {
    fs.unlinkSync(alias);
    fs.symlinkSync(target,alias);
    assert.throws(()=>verifyShellLinks(root));
  }
});

function fixture() {
  const linux = Buffer.alloc(512);
  linux.writeUInt32BE(0x7f454c46);
  linux[4] = 2;
  linux[5] = 1;
  linux.writeUInt16LE(62, 18);
  const mac = Buffer.alloc(512);
  mac.writeUInt32LE(0xfeedfacf);
  mac.writeUInt32LE(0x0100000c, 4);
  const win = Buffer.alloc(512);
  win.writeUInt16LE(0x5a4d);
  win.writeUInt32LE(128, 0x3c);
  win.writeUInt32LE(0x4550, 128);
  win.writeUInt16LE(0x8664, 132);
  return { linux, mac, win };
}

test('each native resource must match both the OS and the CPU', () => {
  const input = fixture();
  for (const target of platforms) {
    for (const platform of platforms)
      assert.equal(matchesPlatform(input[platform], target), platform === target);
    assert.equal(matchesPlatform(input[target].subarray(0, 8), target), false);
  }
  input.win.writeUInt16LE(0xaa64, 132);
  input.mac.writeUInt32LE(0x01000007, 4);
  input.linux.writeUInt16LE(183, 18);
  for (const target of platforms) assert.equal(matchesPlatform(input[target], target), false);
  input.win.writeUInt32LE(0xfffffff0, 0x3c);
  assert.equal(matchesPlatform(input.win, 'win'), false);
});

test('verify the main shell, nested native modules and versioned shared libraries', t => {
  const fs = require('node:fs'), path = require('node:path');
  const root = fs.mkdtempSync(path.join(require('node:os').tmpdir(),'crush-native-'));
  t.after(() => fs.rmSync(root, {recursive:true, force:true}));
  const bytes = fixture();
  assert.throws(()=>verifyShellBinaries('linux',root), /Missing/);
  fs.writeFileSync(path.join(root,'bridge-vessel'), bytes.linux);
  fs.mkdirSync(path.join(root,'resources'));
  const lib = path.join(root,'resources','addon.so.1.0.3');
  fs.writeFileSync(lib, bytes.linux);
  assert.equal(verifyShellBinaries('linux',root),2);
  fs.writeFileSync(lib,bytes.mac);
  assert.throws(()=>verifyShellBinaries('linux',root), /Wrong architecture/);
  fs.writeFileSync(lib,bytes.linux);
  fs.writeFileSync(path.join(root,'resources','adb.exe'),bytes.win);
  assert.throws(()=>verifyShellBinaries('linux',root), /Wrong architecture/);
  fs.writeFileSync(path.join(root,'resources','adb.exe'),bytes.linux);
  fs.writeFileSync(path.join(root,'resources','misplaced.node'),bytes.win);
  assert.throws(()=>verifyShellBinaries('linux',root), /Wrong architecture/);
});

test('shared features keep their target-specific helpers, legal notices and local tools', () => {
  for (const platform of platforms) {
    const names = resourcesFor(platform);
    assert.equal(new Set(names).size, names.length);
    for (const name of ['agent-net', 'remote-daemon', 'remote-file-service', 'device-link-relay',
      'tools', 'drizzle', 'THIRD-PARTY-NOTICES.txt', 'THIRD-PARTY-RESTRICTED.txt'])
      assert(names.includes(name));
    assert.equal(names.includes('linux'), platform === 'linux');
    assert.equal(names.includes('cli'), platform === 'mac');
    assert(!names.some(name => /updater|app\.asar|^cindy-|^elevate/.test(name)));
    assert(names.every(name => /^[a-zA-Z0-9][a-zA-Z0-9_.-]*$/.test(name)));
  }
  assert.throws(() => resourcesFor('other'), /Unexpected target/);
});
