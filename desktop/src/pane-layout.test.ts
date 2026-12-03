import test from 'node:test';
import assert from 'node:assert/strict';
import { paneRatio, paneKey } from './pane-ratio.ts';

test('pane sizing clamps, resets to the bounds and follows the edge under the pointer', () => {
  for (const [value, ratio] of [[NaN,14],[Infinity,14],[0,14],[16.6,17],[100,28]]) assert.equal(paneRatio(value),ratio);
  assert.equal(paneKey(20,'Home',false,false),14);
  assert.equal(paneKey(20,'End',true,true),28);
  assert.equal(paneKey(20,'ArrowLeft',true,false),22);
  assert.equal(paneKey(20,'ArrowRight',false,true),21);
  assert.equal(paneKey(20,'ArrowRight',true,true),19);
  assert.equal(paneKey(20,'ArrowLeft',false,false),18);
  assert.equal(paneKey(20,'Escape',false,false),null);
});
