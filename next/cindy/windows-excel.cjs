'use strict';
// Keep plain Node workers able to load ExcelJS. In the pinned Windows tree,
// archiver's nested ZIP dependencies otherwise produce 240-unit relative paths.
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const {createHash} = require('node:crypto');
const {createRequire} = require('node:module');

const archiver = 'archiver';
const zip = archiver + '/node_modules/zip-stream';
const both = [archiver + '/node_modules/archiver-utils', zip + '/node_modules/archiver-utils'];
// Hash the complete subtree, including transitive dependencies and licenses.
// Leave the two incompatible archiver-utils and readable-stream releases in place.
const moves = [
  ['glob', both, 'df678f1a4c22fd0b18e7ba6480edd80a3ec0f7bdedd943acbd5420504355d6ef'],
  ['lazystream', both, '4753a99cd96e02edbaa72affefad66e35b935470245027bca273868954df178d'],
  ['readdir-glob', [archiver], '5be3f73481e9cf485ea9bbea79e38fd4e1547079a34c7d45a958467554e7f121'],
  ['crc32-stream', [zip + '/node_modules/compress-commons'], '0c95b64e794af747d4aab83e56cd7b0a279a8676440c7313aa899e742f88f395'],
];
const sha = data => createHash('sha256').update(data).digest('hex');
function subtree(base) {
  assert.equal(fs.realpathSync(base), base, 'Unexpected spreadsheet dependency directory');
  const entries = fs.readdirSync(base, {recursive:true}).sort().map(rel=>{
    const file = path.join(base, rel);
    const stat = fs.lstatSync(file);
    assert(stat.isFile() || stat.isDirectory(), 'Unexpected dependency link');
    return [rel.split(path.sep).join('/'), stat.isDirectory() ? null : sha(fs.readFileSync(file))];
  });
  return sha(JSON.stringify(entries));
}
function modules(unpacked) {
  const root = path.join(fs.realpathSync(unpacked), 'node_modules/exceljs/node_modules');
  assert.equal(fs.realpathSync(root), root, 'Unexpected spreadsheet package path');
  return root;
}
function verify(unpacked) {
  const root = modules(unpacked);
  for (const [name, parents, hash] of moves) {
    const target = path.join(root, name);
    assert.equal(subtree(target), hash, 'Changed spreadsheet dependency: ' + name);
    for (const parent of parents) {
      const entry = path.join(root, parent, 'package.json');
      assert(!fs.existsSync(path.join(root, parent, 'node_modules', name)), 'Stale nested dependency');
      assert.equal(createRequire(entry).resolve(name + '/package.json'), path.join(target, 'package.json'));
    }
  }
}
function compact(unpacked, scratch) {
  const root = modules(unpacked);
  const plan = [];
  // Only the just-extracted staging tree is mutable. Verify all inputs before
  // moving anything. Identical copies stay in the scratch area until teardown.
  for (const [name, parents, hash] of moves) {
    for (const [i, parent] of parents.entries()) {
      const folder = path.join(root, parent);
      const source = path.join(folder, 'node_modules', name);
      const dest = path.join(i ? scratch : root, name);
      assert(!fs.existsSync(dest), 'Unexpected dependency collision: ' + name);
      assert(Object.hasOwn(JSON.parse(fs.readFileSync(path.join(folder, 'package.json'))).dependencies, name));
      assert.equal(subtree(source), hash, 'Unexpected upstream dependency: ' + name);
      plan.push([source, dest]);
    }
  }
  fs.mkdirSync(scratch);
  for (const [source, dest] of plan) fs.renameSync(source, dest);
  verify(unpacked);
}
module.exports = {compact, verify};
