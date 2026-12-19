'use strict';

const assert = require('node:assert/strict');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const test = require('node:test');
const { inventory, compare } = require('../verify_vite_output.cjs');

const entries = ['build/index.js', 'renderer/desktop_capture/index.html', 'renderer/main_window/index.html'];
const asset = '.vite/renderer/main_window/chunk.js';
const files = [...entries.map(name => '.vite/' + name), asset];

function build(t) {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'crush-build-'));
  t.after(() => fs.rmSync(root, { recursive: true, force: true }));
  for (const name of files) {
    const output = path.join(root, name.slice('.vite/'.length));
    fs.mkdirSync(path.dirname(output), { recursive: true });
    fs.writeFileSync(output, name);
  }
  return root;
}

function fixture(names, override = {}) {
  return {
    listPackage: () => ['/package.json', '/.vite/build', ...names.map(n => '/' + n)],
    statFile: (_archive, name) => name === '.vite/build' ? { files: {} } : {},
    extractFile: (_archive, name) => Buffer.from(name),
    ...override,
  };
}

test('Vite archive matching requires all entry points and identical asset bytes on every platform', t => {
  const root = build(t);
  const expected = inventory(root);
  assert.equal(expected.size, files.length);
  compare(fixture(files), 'linux', expected);
  compare(fixture(files.map(name => name.replaceAll('/', '\\')).reverse()), 'windows', expected);
  const changed = fixture(files, { extractFile: (_archive, name) => Buffer.from(name === asset ? 'other' : name) });
  assert.throws(() => compare(changed, 'mac', expected), /Different asset/);
  fs.unlinkSync(path.join(root, entries[0]));
  assert.throws(() => inventory(root), /Missing build entry/);
});

test('Vite archive matching rejects stale, missing, duplicate, linked and unpacked assets', t => {
  const expected = inventory(build(t));
  assert.throws(() => compare(fixture(files.slice(0, -1)), 'archive', expected), /Missing 1 assets/);
  for (const extra of [asset, '.vite/build/unused-hash.js']) {
    assert.throws(() => compare(fixture([...files, extra]), 'archive', expected), /Unexpected or repeated/);
  }
  for (const metadata of [{ link: asset }, { unpacked: true }]) {
    const modified = fixture(files, { statFile: () => metadata });
    assert.throws(() => compare(modified, 'archive', expected), /Expected a packed asset/);
  }
});
