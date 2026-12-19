'use strict';
const { test } = require('node:test');
const assert = require('node:assert/strict');
const { describeGhost, describeAdapter, Activity, areaOf } = require('../../packages/plugin-sdk/extensions.mjs');
const { manifest, Registry } = require('../../packages/plugin-sdk/index.cjs');
const codex = require('../../adapters/codex/manifest.json');
const pi = require('../../adapters/pi/manifest.json');

const ghost = { schemaVersion: 3, id: 'demo', version: '1.1.2', minCindyVersion: '0.1.178' };

test('work areas organize the shelf without granting any role to a matching name', () => {
  const ids = ['bridge-history','bridge-codex','crush-net-kit','crush-kioku','crush-github',
    'crush-tencent-docs','crush-ntfy','crush-env-vault'];
  assert.deepEqual(ids.map(areaOf), ['workspace','agents','devices','knowledge','development','documents','automation','system']);
  assert.equal(areaOf('other-bridge-codex'),'other');
  assert.equal(areaOf('crush-net-kit-fork'),'other');
  assert.equal(areaOf('crush-pi'),'agents');
  const model = describeGhost({...ghost, id:'bridge-codex'});
  assert.deepEqual(model.permissions, []);
  assert.equal(model.kind,'ui');
  const rich = describeGhost({...ghost, node:{inheritEnv:true, childSpawn:true}, imEntrance:true,
    mailReader:{subject:'never forward'}, cindy:{model:'never forward'}, systemPrompt:['never forward']});
  for (const permission of ['host-agent','system-prompt','process:environment','process:child','im-entrance','mail'])
    assert.ok(rich.permissions.includes(permission));
  assert.doesNotMatch(JSON.stringify(rich),/never forward/);
});

test('legacy contributions keep worker lifetime separate from visible UI lifetime', () => {
  const ui = describeGhost({ ...ghost, settingsHtml: 'preferences.html', mobile: {} });
  assert.equal(ui.kind, 'ui');
  assert.equal(ui.worker, null);
  assert.deepEqual(ui.surfaces, ['settings']);
  assert.deepEqual(ui.platforms, []);
  const tool = describeGhost({
    ...ghost, launch: 'resident', node: { entry: 'private-path', secretBindings: ['private-key'] },
    tools: [{ name: 'sample_tool', description: 'hidden prompt' }], library: { storage: 'private-path' },
    panel: { entry: 'private-path' }, network: { allowed: ['private-service'] },
  });
  assert.equal(tool.kind, 'tool');
  assert.equal(tool.launch, 'resident');
  assert.equal(tool.worker, 'on-demand');
  assert.equal(tool.idleSeconds, 120);
  assert.equal(tool.minimum, '0.1.178');
  assert.equal(tool.data, 'plugin-private');
  assert.deepEqual(tool.surfaces, ['chat', 'panel']);
  assert.deepEqual(tool.tools, ['sample_tool']);
  assert.ok(tool.permissions.includes('secret-bindings'));
  assert.ok(!/private-path|private-key|hidden prompt|private-service/.test(JSON.stringify(tool)));
  assert.throws(() => tool.tools.push('run'));
  const service = describeGhost({ ...ghost, node: { lifecycle: 'resident' } });
  assert.equal(service.kind, 'service');
  assert.equal(service.launch, 'on-demand');
  assert.equal(service.idleSeconds, null);
  assert.equal(service.idle, 'until-disabled');
  const engine = describeGhost({ ...ghost, harnesses: [{id: 'sample'}] });
  assert.equal(engine.kind, 'agent');
  assert.ok(engine.permissions.includes('harness'));
});

test('a malformed worker, release or capability cannot masquerade as a safe on-demand plugin', () => {
  for (const bad of [
    { schemaVersion: 4 }, { id: 'a/../b' }, { launch: 'auto' }, { version: 'unknown' },
    { node: { lifecycle: 'always' } }, { node: { lifecycle: 'resident', idleTimeoutSeconds: 120 } },
    { node: { idleTimeoutSeconds: 0 } }, { node: { idleTimeoutSeconds: 30.1 } },
    { node: { idleTimeoutSeconds: 3601 } }, { tools: [{ name: 'x' }, { name: 'x' }] },
    { tools: [{ name: 'a\nb' }] }, { tools: Array(257).fill({ name: 'all' }) },
  ]) assert.throws(() => describeGhost({ ...ghost, ...bad }));
});

test('describing native extensions neither loads an adapter nor grants optional Pi', () => {
  const reg = new Registry([codex, pi], ['codex'], () => assert.fail('unexpected activation'));
  const [a, b] = reg.describe();
  assert.deepEqual(a.extension, describeAdapter(manifest(codex)));
  assert.equal(a.extension.kind, 'agent');
  assert.equal(a.extension.health, 'passive');
  assert.equal(a.extension.idle, 'release-on-close');
  assert.equal(a.loaded, false);
  assert.equal(b.extension.worker, null);
  assert.equal(b.enabled, false);
  assert.throws(() => reg.replace(pi));
  assert.throws(() => reg.enable('pi'));
  for (const field of ['argv', 'profile', 'folder']) assert.ok(!Object.hasOwn(a.extension, field));
});

test('activity and admission holds cannot escape the installation or be double released', () => {
  const activity = new Activity();
  const finish = activity.retain('one');
  const other = activity.retain('one');
  finish(); finish();
  assert.equal(activity.count('one'), 1);
  assert.equal(activity.reserveIdle('one', () => false), null);
  const open = activity.reserveIdle('two', () => false);
  assert.throws(() => activity.retain('two'), /BUSY/);
  assert.equal(activity.reserveIdle('two', () => false), null);
  other();
  assert.equal(activity.count('one'), 0);
  assert.equal(activity.reserveIdle('one', () => true), null);
  assert.equal(activity.reserveIdle('one', () => undefined), null);
  assert.equal(activity.reserveIdle('one', () => { throw Error('unknown'); }), null);
  open();
  const second = activity.reserveIdle('two', () => {
    assert.throws(() => activity.retain('two'), /BUSY/);
    return false;
  });
  open();
  assert.throws(() => activity.retain('two'), /BUSY/);
  second();
  activity.retain('two')();
  assert.equal(activity.count('two'), 0);
});
