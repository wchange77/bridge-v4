'use strict';
const assert = require('node:assert/strict');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const {createHash} = require('node:crypto');
const {test} = require('node:test');
const {assemble, verify} = require('../cindy/mac-helpers.cjs');

const receipt = 'crush-macos-helpers.json';
const menu = 'menubar/xdt-macos-menubar-helper';
const island = 'agent-island/xdt-macos-agent-island-helper';
const plist = menu + '.Info.plist';
const sha = x => createHash('sha256').update(x).digest('hex');
const posix = {skip:process.platform === 'win32' && 'Apple assembly requires POSIX executable bits'};

function fixture(t) {
  const home = fs.mkdtempSync(path.join(os.tmpdir(), 'swift-stage-'));
  t.after(()=>fs.rmSync(home, {recursive:true, force:true}));
  const [native, input, dest] = ['native', 'build', 'candidate'].map(s=>path.join(home, s));
  for (const root of [native, input, dest]) {
    for (const dir of ['menubar', 'agent-island']) fs.mkdirSync(path.join(root, dir), {recursive:true});
  }
  const xml = '<string>work.bridge.vessel.menubar</string>';
  fs.writeFileSync(path.join(native, 'menubar/Info.plist'), '<string>$(PRODUCT_BUNDLE_IDENTIFIER)</string>');
  fs.writeFileSync(path.join(input, plist), xml);
  const meta = {target:'arm64-apple-macos14.0', plist:sha(xml), sources:{}, programs:{}};
  for (const id of [menu, island]) {
    const swift = id.replace('/xdt-', '/') + '.swift';
    fs.writeFileSync(path.join(native, swift), swift);
    meta.sources[swift] = sha(swift);
    // Header-only fixtures are never executed.
    const header = Buffer.alloc(32);
    header.writeUInt32LE(0xfeedfacf);
    header.writeUInt32LE(0x0100000c, 4);
    header.writeUInt32LE(2, 12);
    const bytes = Buffer.concat([header, Buffer.from(id === menu ? xml : 'island')]);
    fs.writeFileSync(path.join(input, id), bytes);
    fs.chmodSync(path.join(input, id), 0o755);
    meta.programs[id] = sha(bytes);
  }
  fs.writeFileSync(path.join(input, receipt), JSON.stringify(meta));
  fs.writeFileSync(path.join(dest, menu), 'unmodified');
  return {home, native, input, dest, meta};
}

test('Mac assembly checks both source files, binaries and embedded metadata', posix, t=>{
  const {native, input, dest, meta} = fixture(t);
  assemble(native, input, dest);
  assert.deepEqual(verify(native, dest), meta);
  fs.appendFileSync(path.join(native, 'agent-island/macos-agent-island-helper.swift'), '// update');
  assert.throws(()=>verify(native, dest), /Stale Mac/);
});

test('a bad second program does not replace the first one', posix, t=>{
  const {native, input, dest} = fixture(t);
  fs.appendFileSync(path.join(input, island), 'changed');
  assert.throws(()=>assemble(native, input, dest), /Stale Mac/);
  assert.equal(fs.readFileSync(path.join(dest, menu), 'utf8'), 'unmodified');
});

test('the architecture, executable kind, embedded identity and mode are independent checks', posix, t=>{
  const {native, input, meta} = fixture(t);
  const file = path.join(input, menu);
  const original = fs.readFileSync(file);
  for (const [at, value] of [[4, 0x01000007], [12, 6], [32, 0]]) {
    const bytes = Buffer.from(original);
    bytes.writeUInt32LE(value, at);
    fs.writeFileSync(file, bytes);
    meta.programs[menu] = sha(bytes);
    fs.writeFileSync(path.join(input, receipt), JSON.stringify(meta));
    assert.throws(()=>verify(native, input), /arm64 Mach-O|embedded menu/);
  }
  fs.chmodSync(file, 0o644);
  assert.throws(()=>verify(native, input), /Invalid mode/);
});

test('helper input and destination folders cannot be redirected by links', posix, t=>{
  const {home, native, input, dest} = fixture(t);
  const link = path.join(home, 'link');
  fs.symlinkSync(input, link);
  assert.throws(()=>assemble(native, link, dest), /Invalid helper directory/);
  fs.rmdirSync(path.join(dest, 'agent-island'));
  fs.symlinkSync(path.join(input, 'agent-island'), path.join(dest, 'agent-island'));
  assert.throws(()=>assemble(native, input, dest), /Unexpected helper directory/);
  assert.equal(fs.readFileSync(path.join(dest, menu), 'utf8'), 'unmodified');
});
