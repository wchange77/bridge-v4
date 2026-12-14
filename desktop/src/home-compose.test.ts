import assert from 'node:assert/strict';
import { test } from 'node:test';
import { parseGoal, guardComposition } from './home-compose.ts';

test('正文按码点和 UTF-8 字节计数，收件人另算，超限不截断', () => {
  for (const [text, bytes] of [['测', 480], ['🚄', 640]] as const) {
    const body = text.repeat(160);
    const parsed = parseGoal('@bob ' + body, '', 'alice');
    assert.equal(parsed.error, '');
    assert.deepEqual(parsed.input, { goal: body, to_member: 'bob', check: undefined });
    assert.match(parsed.count, new RegExp('160/160.*' + bytes + '/640'));
    assert.match(parseGoal(body + text, 'bob', 'alice').error, /160.*640/);
  }
  assert.equal(parseGoal('沿用旧接口', '@alice', 'alice').input.to_member, null);
  assert.equal(parseGoal('@alice 任务', '', 'alice').input.to_member, null);
  assert.match(parseGoal('@bob 目标', 'carol', 'alice').error, /收件人/);
  assert.match(parseGoal('@-bob 目标', '', 'alice').error, /收件人/);
  assert.match(parseGoal('目标', 'a b', 'alice').error, /收件人/);
  assert.match(parseGoal('目标', 'bob', 'alice', 'shell').error, /验收/);
});

test('选词回车、同一事件内的隐式提交和旧版键码 229 都不派卡', async () => {
  const form = new EventTarget();
  const composing = guardComposition(form as HTMLFormElement);
  form.dispatchEvent(new Event('compositionstart'));
  assert.ok(composing());
  form.dispatchEvent(Object.assign(new Event('keydown'), { key: 'Enter', isComposing: true }));
  form.dispatchEvent(new Event('compositionend'));
  assert.ok(composing());
  await new Promise(resolve => setTimeout(resolve, 0));
  assert.equal(composing(), false);
  form.dispatchEvent(Object.assign(new Event('keydown'), { key: 'Enter', keyCode: 229 }));
  assert.ok(composing());
});
