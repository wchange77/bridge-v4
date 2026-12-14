import { test } from 'node:test';
import assert from 'node:assert/strict';
import { moves, needsStop, type Execution } from './home-transfer-logic.ts';

const first = (): Execution => ({ state: { project_id: 'a', work_id: 'w', owner_device: 'a', device: 'b',
  head_sha: 'x', phase: 'active', round: 1, can_write: false, target_device: null, target_sha: null },
  local_id: null, local_sha: null, paused: false });

test('新机只能先申请，原端失联或别的设备不能接手', () => {
  const e = first();
  assert.deepEqual(moves(e), ['prepare']);
  Object.assign(e.state, { target_device: 'b', target_sha: 'x', phase: 'prepared' });
  assert.deepEqual(moves(e), []);
  e.state.phase = 'released';
  assert.deepEqual(moves(e), ['claim']);
  e.state.device = 'c';
  assert.deepEqual(moves(e), []);
  e.state.device = 'b'; e.state.head_sha = 'y';
  assert.deepEqual(moves(e), []);
});
test('原机停写后只准撤回未领取的交接，版本变化需要重新申请', () => {
  const e = first();
  Object.assign(e.state, { device: 'a', can_write: true });
  e.local_id = 'old'; e.local_sha = 'y';
  assert.deepEqual(moves(e), ['publish']);
  Object.assign(e.state, { target_device: 'b', target_sha: 'x', phase: 'prepared' });
  assert.deepEqual(moves(e), ['cancel']);
  e.local_sha = 'x';
  assert.deepEqual(moves(e), ['release','cancel']);
  e.state.phase = 'released'; e.paused = true;
  assert.deepEqual(moves(e), ['cancel']);
  e.state.phase = 'active';
  assert.deepEqual(moves(e), ['resume']);
  assert.ok(needsStop('publish') && needsStop('release') && needsStop('fail'));
  e.paused = false; e.child = true;
  assert.deepEqual(moves(e), ['fail']);
  e.local_sha = 'failed-unpublished';
  assert.deepEqual(moves(e), ['fail','publish']);
  assert.deepEqual(moves({...e,child:false}), ['publish']);
  e.state.phase = 'failed'; e.paused = true;
  assert.deepEqual(moves(e), ['retry']);
});
