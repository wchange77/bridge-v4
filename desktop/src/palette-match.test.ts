import test from 'node:test';
import assert from 'node:assert/strict';
import { fuzzyScore, rankCommands } from './palette-match.ts';

test('command matching puts literal and prefix matches ahead of loose matches', () => {
  const candidates = [{ label:'diff-navigation' }, { label:'DN' }, { label:'Files', keywords:'dn 差异' }, { label:'Other' }];
  assert.deepEqual(rankCommands(candidates,'dN').map(({ label }) => label),['DN','Files','diff-navigation']);
  assert.equal(rankCommands(candidates,'files 差异')[0],candidates[2]);
  assert.equal(fuzzyScore('🚢 项目','🚢 项目'),3);
  assert.equal(fuzzyScore('a','a z'),Infinity);
  assert.equal(fuzzyScore('x','  '),0);
  assert.deepEqual(rankCommands(candidates,'zz'),[]);
  assert.equal(rankCommands(Array.from({ length:100 }, () => candidates[0]),'').length,24);
});
