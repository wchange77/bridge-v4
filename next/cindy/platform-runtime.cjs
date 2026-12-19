'use strict';
// These pins are from the three verified Cindy v0.1.184 release packages.
// Executable files are inspected as bytes. Never launch a daemon to check it.
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { createHash } = require('node:crypto');
const targets = {
  linux: {
    platform: 'linux', arch: 'x64',
    archive: '167f7d5c6097fde1e856aaa641e087b28165a7e800ae3f550ddba3ae2da67ddb',
    net: '41b7d00a27d1d3f1050c97a83e024f20e4aaccb1448e106ac81067ff7ebe6f9c',
    daemon: '0af935df5cf03b2fe890e1169bc24f27d013c997eb5d840ab6cec9bbe9af864a',
    desktop: ['cindy-linux-desktop-capture', 'cindy-linux-desktop-input', 'cindy-linux-desktop-clipboard'],
  },
  mac: {
    platform: 'darwin', arch: 'arm64',
    archive: '00939b483000b2452eec4ee4a7a565226e1cc7c9cb5cb0a630796d92b2a62887',
    net: 'fbebf318c998bec1fd7bfd38c8e04e2744c9b5b40af12e5e1f9d3690fff0cc88',
    daemon: '51618ef0d0f2ad8fb9d3dab215646b7c8110bea15e60d3ebab5d2e60a091eee8',
    desktop: ['cindy-macos-desktop-capture', 'cindy-macos-desktop-input', 'cindy-ai-virtual-display',
      'cindy-viewer-display', 'cindy-macos-remote-credentials'],
  },
  win: {
    platform: 'win32', arch: 'x64',
    archive: 'f51732b4966cc7547bf1a134cd7a342d0fe0a8996b51e12d54e7d16e28ae2c9a',
    net: 'c71ea0ad4962d07e6336a697cd34faac69ca1a38eeba40a826385423b98ec426',
    daemon: '6cd1fca27e7f73ac37b7668c2e5058978a189c403de77ee2f25b22e46a5fce2f',
    desktop: ['cindy-windows-desktop-host.exe', 'cindy-windows-desktop-host.node', 'cindy-windows-desktop-input.exe'],
  },
};

function resourcesFor(platform) {
  assert(Object.hasOwn(targets, platform), 'Unexpected target');
  // Match the desktop's extra resources. Exclude updater, upstream source
  // metadata, the old app and its branding. Use *this target's* dependencies.
  const shared = [
    'THIRD-PARTY-NOTICES.txt', 'THIRD-PARTY-RESTRICTED.txt', 'agent-net', 'anthropic-compat-proxy',
    'bot-packages', 'cc-manager', 'companion-preset-avatars', 'device-link-relay', 'drizzle', 'ghost-trust.json',
    'legacy-teammate-avatars', 'pi-manager', 'remote-daemon', 'remote-file-service',
    'system-skills', 'teammate-portrait-gallery.png', 'tools',
  ];
  if (platform === 'linux') shared.push('linux');
  if (platform === 'mac') shared.push('cli');
  return shared;
}

function matchesPlatform(bytes, platform) {
  if (bytes.length < 64) return false;
  if (platform === 'linux') return bytes.readUInt32BE(0) === 0x7f454c46 &&
    bytes[4] === 2 && bytes[5] === 1 && bytes.readUInt16LE(18) === 62;
  if (platform === 'mac') return bytes.readUInt32LE(0) === 0xfeedfacf && bytes.readUInt32LE(4) === 0x0100000c;
  if (platform === 'win' && bytes.readUInt16LE(0) === 0x5a4d) {
    const pe = bytes.readUInt32LE(0x3c);
    return pe >= 64 && pe + 6 <= bytes.length && bytes.readUInt32LE(pe) === 0x4550 && bytes.readUInt16LE(pe + 4) === 0x8664;
  }
  return false;
}

function requireNative(file, platform, name) {
  const header = Buffer.alloc(4096);
  const fd = fs.openSync(file, 'r');
  try {
    const size = fs.readSync(fd, header, 0, header.length, 0);
    assert(matchesPlatform(header.subarray(0, size), platform), 'Wrong architecture for ' + platform + ' ' + name);
  } finally { fs.closeSync(fd); }
}

// The pinned Android platform-tools set for Windows is a standalone x86
// executable and its two matching DLLs. Never allow a general x86 exception.
const androidTools = {
  'adb.exe': 'a869f3ea7aef67f7c36b2009b23d182182dcc2524126652c3b71872b442e541a',
  'AdbWinApi.dll': '6d8415e9156587d42cffebf43909dde7a89244904cdcbe23144a682ce9832f6d',
  'AdbWinUsbApi.dll': 'de5fff389a6017f513b345d81905a97e71df174162f9de03dbd09ba3dbb8c469',
};

function verifyShellBinaries(platform, shell) {
  assert(Object.hasOwn(targets, platform), 'Unexpected target');
  const root = fs.realpathSync(shell);
  const entry = {linux:'bridge-vessel', mac:'舰桥.app/Contents/MacOS/BridgeVessel', win:'crush-bridge.exe'}[platform];
  const android = new Map(platform === 'win' ? Object.entries(androidTools)
    .map(([name, hash]) => ['resources/tools/android-platform-tools/win32-x64/' + name, hash]) : []);
  let total = 0, main = false;
  for (const file of fs.readdirSync(root, { recursive:true, withFileTypes:true })) {
    if (!file.isFile()) continue;
    const pathName = path.join(file.parentPath, file.name);
    const relative = path.relative(root, pathName).split(path.sep).join('/');
    if (relative === entry) main = true;
    else if (!/\.(?:node|so(?:\.\d+)*|dylib|dll|exe)$/i.test(file.name)) continue;
    if (android.has(relative)) {
      const hash = createHash('sha256').update(fs.readFileSync(pathName)).digest('hex');
      assert.equal(hash, android.get(relative), 'Unexpected Android tool ' + file.name);
      android.delete(relative);
    } else requireNative(pathName, platform, relative);
    total++;
  }
  assert(main && !android.size, 'Missing shell executable or Android tools');
  return total;
}

async function verifyPlatform(platform, root, load, { upstream = false } = {}) {
  const target = targets[platform];
  for (const name of resourcesFor(platform)) {
    const stat = fs.lstatSync(path.join(root, name));
    assert(stat.isDirectory() || stat.isFile(), 'Invalid resource ' + name);
  }
  const directory = fs.realpathSync(root);
  const file = rel => {
    const name = path.join(directory, rel);
    assert(fs.lstatSync(name).isFile() && fs.realpathSync(name) === name, 'Invalid platform file ' + rel);
    return name;
  };
  const checkNative = (rel, executable = true) => {
    const name = file(rel);
    requireNative(name, platform, rel);
    if (executable && platform !== 'win' && process.platform !== 'win32') fs.accessSync(name, fs.constants.X_OK);
  };
  const networkModule = 'agent-net/cindy-agent-net.node';
  checkNative(networkModule, false);
  const hash = rel => createHash('sha256').update(fs.readFileSync(file(rel))).digest('hex');
  if (upstream) assert.equal(hash('app.asar'), target.archive, 'Unexpected Cindy application archive');
  const triplet = target.platform + '-' + target.arch;
  const pty = platform === 'linux' ? 'build/Release' : 'prebuilds/' + triplet;
  const suffix = { linux: 'so', win: 'dll', mac: 'dylib' }[platform];
  const unpacked = 'app.asar.unpacked/';
  checkNative(unpacked + 'node_modules/better-sqlite3/build/Release/better_sqlite3.node', false);
  checkNative(unpacked + 'node_modules/node-pty/' + pty + '/pty.node', false);
  checkNative(unpacked + 'native/sqlite-vec/' + triplet + '/vec0.' + suffix, false);
  assert.equal(hash(networkModule), target.net, 'Unexpected agent network module');
  assert.equal(hash('device-link-relay/relay.mjs'), 'c96a497d84cc5435fb26ad98f66c257c5d5c197b1185d468c31489f9a8745e4e');
  assert.equal(hash('remote-file-service/file-service.mjs'), '7f285ce47d90e9de0a5e7937411fb520a4511b4218d15add5373dc6dd12ad80d');
  for (const name of target.desktop) checkNative('tools/remote-desktop/' + name);
  checkNative('remote-daemon/release/native/' + (platform === 'win' ? 'node.exe' : 'node'));
  if (platform === 'mac') {
    checkNative('remote-daemon/release/CindyRemoteDaemon.app/Contents/MacOS/CindyRemoteDaemon');
    if (process.platform !== 'win32') fs.accessSync(file('cli/cindy'), fs.constants.X_OK);
  }
  load('tsx/cjs');
  const { readDaemonRelease } = load('./apps/remote-daemon/src/service/release.ts');
  const { computeDirectorySha256 } = load('./apps/remote-daemon/src/upgrade/versionedStore.ts');
  const release = path.join(directory, 'remote-daemon/release');
  assert(fs.lstatSync(release).isDirectory());
  const manifest = file('remote-daemon/release-manifest.json');
  const data = await readDaemonRelease(release, manifest, target);
  assert.equal(data.version, '0.1.184');
  assert.equal(data.sha256, target.daemon, 'Unexpected daemon manifest');
  assert.equal(await computeDirectorySha256(release), target.daemon, 'Unexpected daemon contents');
}
// Framework links must stay relative and resolve inside the shipped shell.
function verifyShellLinks(shell) {
  const root = fs.realpathSync(shell);
  let count = 0;
  function visit(directory) {
    for (const entry of fs.readdirSync(directory, { withFileTypes: true })) {
      const file = path.join(directory, entry.name);
      if (entry.isDirectory()) visit(file);
      if (!entry.isSymbolicLink()) continue;
      const link = fs.readlinkSync(file);
      assert(!path.isAbsolute(link) && !path.win32.isAbsolute(link), 'Absolute shell link');
      const relative = path.relative(root, fs.realpathSync(file));
      assert(relative && !relative.startsWith('..' + path.sep) && relative !== '..' && !path.isAbsolute(relative),
        'Escaping shell link');
      count++;
    }
  }
  visit(root);
  return count;
}
module.exports = { resourcesFor, matchesPlatform, verifyPlatform, verifyShellLinks, verifyShellBinaries };
