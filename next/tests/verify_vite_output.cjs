// Compare all Vite output from an empty build directory to the actual app archives.
'use strict';

const assert = require('node:assert/strict');
const { createHash } = require('node:crypto');
const fs = require('node:fs');
const { createRequire } = require('node:module');
const path = require('node:path');

function sha(data) {
  return createHash('sha256').update(data).digest('hex');
}

function inventory(root) {
  const entries = new Map();
  function visit(dir, prefix) {
    for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
      const name = prefix + '/' + entry.name;
      const file = path.join(dir, entry.name);
      if (entry.isDirectory()) visit(file, name);
      else {
        assert(entry.isFile(), 'Unexpected build link or special file in ' + name);
        entries.set(name, sha(fs.readFileSync(file)));
      }
    }
  }
  assert(fs.lstatSync(root).isDirectory(), 'Expected an independent Vite output directory');
  visit(root, '.vite');
  for (const name of ['build/index.js', 'renderer/main_window/index.html', 'renderer/desktop_capture/index.html']) {
    assert(entries.has('.vite/' + name), 'Missing build entry ' + name);
  }
  return entries;
}

function compare(asar, archive, expected) {
  const remaining = new Map(expected);
  for (const raw of asar.listPackage(archive)) {
    const name = raw.replaceAll('\\', '/').replace(/^\//, '');
    if (!name.startsWith('.vite/')) continue;
    const info = asar.statFile(archive, name, false);
    assert(!info.link && !info.unpacked, 'Expected a packed asset in ' + name);
    if (info.files) continue;
    assert(remaining.has(name), 'Unexpected or repeated asset ' + name);
    assert.equal(sha(asar.extractFile(archive, name)), remaining.get(name), 'Different asset ' + name);
    remaining.delete(name);
  }
  assert(!remaining.size, 'Missing ' + remaining.size + ' assets, first ' + remaining.keys().next().value);
}

if (require.main === module) {
  const [root, ...archives] = process.argv.slice(2);
  assert(root && archives.length, 'Usage: node tests/verify_vite_output.cjs FRESH_VITE_DIR APP_ASAR ...');
  const version = require('../cindy/version.json').desktop.replaceAll('.', '');
  const asar = createRequire(path.resolve(__dirname, '../.work/cindy-' + version, 'package.json'))('@electron/asar');
  const expected = inventory(root);
  for (const archive of archives) compare(asar, archive, expected);
  const digest = createHash('sha256');
  for (const name of [...expected.keys()].sort()) {
    digest.update(name).update('\0').update(Buffer.from(expected.get(name), 'hex'));
  }
  console.log(archives.length, 'archives match', expected.size, 'Vite assets', digest.digest('hex'));
}

module.exports = { inventory, compare };
