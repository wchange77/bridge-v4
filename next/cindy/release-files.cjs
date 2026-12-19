'use strict';

const fs = require('node:fs');
const path = require('node:path');
const { createHash } = require('node:crypto');

function present(name) {
  return fs.lstatSync(name, { throwIfNoEntry: false });
}

// The upstream archive carries SSH client test material. Keep it outside the
// root passed to @electron/asar, in the same per-build temporary directory.
function separateTests(stage) {
  if (!/^(linux|win|mac)-stage-[A-Za-z0-9]{6}$/.test(path.basename(stage)) ||
      fs.realpathSync(stage) !== stage) throw new Error('Unexpected build stage');
  let folder = stage;
  for (const part of ['app', 'node_modules', 'ssh2', 'test']) {
    folder = path.join(folder, part);
    const item = present(folder);
    if (!item && part === 'test') return;
    if (!item?.isDirectory() || item.isSymbolicLink() || fs.realpathSync(folder) !== folder)
      throw new Error('Unexpected SSH dependency directory');
  }
  const target = path.join(stage, 'ssh2-tests');
  if (present(target)) throw new Error('Occupied fixture destination');
  fs.renameSync(folder, target);
}

// The Swift credential prompt reads localized UI labels from these resources.
// Only the two reviewed upstream catalogs may use this filename.
const labels = 'tools/remote-desktop/CindyRemoteCredentials_CindyRemoteCredentials.bundle/';
const approvedLabels = [
  [labels + 'Contents/Resources/credentials.json', '6933c4b1daeaf3ae6aba3bcc531f2aab329a360ebea100138ec7f2dba1bc73f1'],
  [labels + 'credentials.json', '56125ec9abfac3f5c9f7ca1bb31809ef4b1c5b44a27e2c19f5b3eddd9de317e5'],
];

function verifyReleaseFiles(names, resources, platform) {
  const catalogs = new Map(platform === 'mac' ? approvedLabels : []);
  const forbidden = /(?:^|\/)(?:node_modules\/ssh2\/test|\.ssh|\.git|\.codex|\.aws)(?:\/|$)|(?:^|\/)(?:id_(?:rsa|ecdsa|ed25519|dsa)|\.env|\.npmrc|\.netrc|(?:auth|credentials)\.json|[^/]+\.(?:key|pem|ppk|p12|pfx|sqlite3?|kdbx))$/i;
  const check = name => {
    if (forbidden.test(name.replaceAll('\\', '/')))
      throw new Error('Unexpected development fixture in runtime');
  };
  for (const name of names) check(name);
  const stack = [resources];
  while (stack.length) {
    const current = stack.pop();
    for (const entry of fs.readdirSync(current, { withFileTypes: true })) {
      const name = path.join(current, entry.name);
      const rel = path.relative(resources, name).split(path.sep).join('/');
      if (catalogs.has(rel)) {
        if (!entry.isFile() || fs.lstatSync(name).size > 8192 ||
            createHash('sha256').update(fs.readFileSync(name)).digest('hex') !== catalogs.get(rel))
          throw new Error('Unexpected localization catalog');
        catalogs.delete(rel);
      } else check(rel);
      if (entry.isDirectory() && !entry.isSymbolicLink()) stack.push(name);
    }
  }
  if (catalogs.size) throw new Error('Missing localization catalog');
}

module.exports = { separateTests, verifyReleaseFiles };
