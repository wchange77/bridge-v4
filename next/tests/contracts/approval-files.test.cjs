'use strict';
const assert = require('node:assert/strict');
const test = require('node:test');
const { approvalDatabases } = require('../cross-device/approval-probe.cjs');

const one = '1'.repeat(64) + '.sqlite';
const two = 'b'.repeat(64) + '.sqlite';

test('the public lock probe counts both real locks but excludes their paired Mac metadata', () => {
  const entries = ['._' + two, one, two + '-journal', '._' + one, two];
  assert.deepEqual(approvalDatabases(entries, 'darwin'), [one, two]);
  for (const system of ['linux', 'win32']) {
    assert.deepEqual(approvalDatabases([two, one, one + '-wal'], system), [one, two]);
    assert.throws(() => approvalDatabases(entries, system), /Unexpected/);
  }
});

test('metadata cannot stand in for a missing lock or conceal an unrelated database', () => {
  for (const names of [['._' + one], [one, '._' + two], [one, '._extra.sqlite'], [one, 'other.sqlite']])
    assert.throws(() => approvalDatabases(names, 'darwin'), /Unexpected/);
  assert.deepEqual(approvalDatabases([], 'darwin'), []);
});
