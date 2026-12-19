// Build the two public Swift programs on macOS. The assembly host may be on
// another OS. Only unsigned QA artifacts and their input hashes cross hosts.
'use strict';
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const {createHash} = require('node:crypto');
const {execFileSync} = require('node:child_process');

const target = 'arm64-apple-macos14.0';
const records = [
  ['menubar', 'macos-menubar-helper'],
  ['agent-island', 'macos-agent-island-helper'],
];
const plist = 'menubar/xdt-macos-menubar-helper.Info.plist';
const receipt = 'crush-macos-helpers.json';
const sha = data => createHash('sha256').update(data).digest('hex');

function read(root, name, executable = false) {
  assert(fs.lstatSync(root).isDirectory(), 'Invalid helper directory');
  const file = path.join(fs.realpathSync(root), name);
  const st = fs.lstatSync(file);
  assert(st.isFile() && fs.realpathSync(file) === file, 'Invalid helper path: ' + name);
  assert(st.size > 0 && st.size <= 16 * 1024 * 1024, 'Invalid size: ' + name);
  if (executable) assert.equal(st.mode & 0o7777, 0o755, 'Invalid mode: ' + name);
  return fs.readFileSync(file);
}
function info(native) {
  const input = read(native, 'menubar/Info.plist').toString('utf8');
  assert.equal(input.split('$(PRODUCT_BUNDLE_IDENTIFIER)').length, 2);
  return Buffer.from(input.replace('$(PRODUCT_BUNDLE_IDENTIFIER)', 'work.bridge.vessel.menubar'));
}
function describe(native, tools) {
  const xml = info(native);
  assert(read(tools, plist).equals(xml), 'Stale menu bar metadata');
  const hashes = {target, plist: sha(xml), sources: {}, programs: {}};
  for (const [folder, base] of records) {
    const name = folder + '/xdt-' + base;
    const source = folder + '/' + base + '.swift';
    const body = read(tools, name, true);
    assert(body.length >= 32 && body.readUInt32LE(0) === 0xfeedfacf &&
      body.readUInt32LE(4) === 0x0100000c && body.readUInt32LE(12) === 2,
      'Expected an arm64 Mach-O executable: ' + name);
    if (folder === 'menubar') assert(body.includes(xml), 'Missing embedded menu bar metadata');
    hashes.sources[source] = sha(read(native, source));
    hashes.programs[name] = sha(body);
  }
  return hashes;
}
function verify(native, tools) {
  const hashes = describe(native, tools);
  assert.deepEqual(JSON.parse(read(tools, receipt)), hashes, 'Stale Mac helper inputs or programs');
  return hashes;
}
function build(native, tools) {
  assert(process.platform === 'darwin' && process.arch === 'arm64', 'Build on an arm64 Mac');
  fs.mkdirSync(tools);
  for (const [folder, base] of records) {
    fs.mkdirSync(path.join(tools, folder));
    const name = path.join(tools, folder, 'xdt-' + base);
    const args = ['-O', '-target', target];
    if (folder === 'menubar') {
      const file = path.join(tools, plist);
      fs.writeFileSync(file, info(native), {flag:'wx'});
      args.push('-parse-as-library', '-Xlinker', '-sectcreate', '-Xlinker', '__TEXT',
        '-Xlinker', '__info_plist', '-Xlinker', file);
    }
    args.push(path.join(native, folder, base + '.swift'), '-o', name);
    execFileSync('swiftc', args, {stdio:'inherit'});
    fs.chmodSync(name, 0o755);
  }
  fs.writeFileSync(path.join(tools, receipt), JSON.stringify(describe(native, tools), null, 2) + '\n',
    {flag:'wx'});
  return verify(native, tools);
}
function assemble(native, prepared, tools) {
  // Check every input before changing the disposable application shell.
  const hashes = verify(native, prepared);
  assert(fs.lstatSync(tools).isDirectory(), 'Invalid tool directory');
  const root = fs.realpathSync(tools);
  const names = [...Object.keys(hashes.programs), plist, receipt];
  for (const name of names) {
    const dir = path.dirname(path.join(root, name));
    assert.equal(fs.realpathSync(dir), dir, 'Unexpected helper directory');
  }
  for (const name of names) {
    const dst = path.join(root, name);
    const mode = name === plist || name === receipt ? 0o644 : 0o755;
    const tmp = dst + '.new-' + process.pid;
    fs.writeFileSync(tmp, read(prepared, name), {flag:'wx', mode});
    fs.chmodSync(tmp, mode);
    fs.renameSync(tmp, dst);
  }
  verify(native, tools);
}
module.exports = {build, assemble, verify};
if (require.main === module) {
  assert.equal(process.argv.length, 4, 'Usage: node mac-helpers.cjs <native> <new-output-folder>');
  console.log(JSON.stringify(build(path.resolve(process.argv[2]), path.resolve(process.argv[3]))));
}
