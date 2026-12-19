'use strict';
const { test } = require('node:test');
const assert = require('node:assert/strict');
const { releases, decide, reconcile } = require('../../packages/plugin-sdk/releases.mjs');
const old = 'a'.repeat(64);
const [engine, history] = releases({
  'crush-codex-0.6.5.crush': '1'.repeat(64),
  'crush-history-0.5.2.crush': '2'.repeat(64),
}, { 'bridge-codex': [old] });

function current(release = engine) {
  return {id: release.id, instance: release.id, revision: 'approved-1', version: release.version,
    digest: release.digest, approved: true, enabled: true, retired: false, ambiguous: false};
}
function previous() { return {...current(), version: '0.6.0', digest: old}; }
function harness() {
  const items = new Map(), seen = new Set(), calls = [];
  let active = true;
  const ports = {
    async readSeen() { return [...seen]; },
    async writeSeen(ids) { seen.clear(); for (const id of ids) seen.add(id); },
    assertCurrent() { if (!active) throw Error('changed'); },
    read(r) { return items.get(r.id) ?? null; },
    async inspect(r) { return r; },
    async apply(r, prior, check) {
      check();
      assert.ok(seen.has(r.id));
      calls.push([r.id, prior ? 'update' : 'install']);
      items.set(r.id, current(r));
      return 'committed';
    },
  };
  return {items, seen, calls, ports, switchOwner() { active = false; }};
}

test('only a pinned, enabled, approved, earlier release of the same instance is upgradable', () => {
  assert.equal(engine.harness, 'codex');
  assert.equal(history.harness, null);
  assert.equal(history.ui, true);
  assert.equal(decide(engine, null, false), 'install');
  assert.equal(decide(engine, null, true), 'removed');
  assert.equal(decide(engine, previous(), true), 'upgrade');
  assert.equal(decide(engine, current(), true), 'current');
  for (const change of [
    {id: 'other'}, {version: '0.6.5'}, {version: '0.6.6'}, {version: '0.6.1-rc.2'}, {ambiguous: true},
    {digest: '0'.repeat(64)}, {approved: false}, {retired: true}, {enabled: false},
  ]) assert.ok(['foreign','disabled','unapproved'].includes(decide(engine, {...previous(), ...change}, true)));
  for (const file of ['../crush-codex-0.6.5.crush','crush-pi-1.0.0.crush','crush-unknown-1.0.0.crush']) {
    assert.throws(() => releases({[file]: old}, {}));
  }
  assert.throws(() => releases({[engine.file]: old, 'crush-codex-0.6.1.crush': old}, {}));
  assert.throws(() => releases({[engine.file]: 'bad'}, {}));
  assert.throws(() => releases({[engine.file]: old}, {[engine.id]: ['bad']}));
});

test('first use and explicit disable or removal survive a later reconciliation', async () => {
  const {ports, items, calls} = harness();
  const catalog = [engine, history];
  assert.deepEqual((await reconcile(catalog, ports)).map(x => x.status), ['installed', 'installed']);
  items.delete(engine.id);
  items.get(history.id).enabled = false;
  assert.deepEqual((await reconcile(catalog, ports)).map(x => x.status), ['removed', 'disabled']);
  assert.equal(calls.length, 2);
});

test('an active installation defers only its own update and can be retried when idle', async () => {
  const {ports, items, calls} = harness();
  items.set(engine.id, previous());
  const apply = ports.apply;
  ports.apply = async (release, prior, check) => prior ? 'busy' : apply(release, prior, check);
  const pass = () => reconcile([engine, history], ports);
  assert.deepEqual((await pass()).map(x => x.status), ['deferred', 'installed']);
  assert.deepEqual(items.get(engine.id), previous());
  ports.apply = apply;
  assert.deepEqual((await pass()).map(x => x.status), ['updated', 'current']);
  assert.deepEqual(calls, [[history.id, 'install'], [engine.id, 'update']]);
});

test('a broken package or worker never prevents other plugins from loading or discloses its error', async () => {
  for (const failure of ['inspect','digest','id','version','apply','commit']) {
    const {ports, items} = harness();
    const apply = ports.apply;
    ports.inspect = async r => {
      if (r !== engine) return r;
      if (failure === 'inspect') throw Error('synthetic-private-path');
      if (['digest', 'id', 'version'].includes(failure)) return {...r, [failure]:'synthetic-private-path'};
      return r;
    };
    ports.apply = async (r, prior, check) => {
      if (r === engine && failure === 'apply') throw Error('synthetic-private-path');
      return r === engine && failure === 'commit' ? 'committed' : apply(r, prior, check);
    };
    const result = await reconcile([engine, history], ports);
    assert.deepEqual(result, [{id:engine.id,status:'failed'},{id:history.id,status:'installed'}]);
    assert.deepEqual([...items.keys()], [history.id]);
  }
});

test('only a definite rejection under the install lock permits retry after first-use failure', async () => {
  for (const ambiguous of [false,true]) {
    const {ports, seen, items} = harness();
    const apply = ports.apply;
    seen.add('another-plugin');
    ports.apply = async (r, previous, check, cancelUnplaced) => {
      if (ambiguous) throw Error('unknown after placement');
      return cancelUnplaced();
    };
    assert.equal((await reconcile([engine], ports))[0].status, 'failed');
    assert.equal(seen.has(engine.id), ambiguous);
    assert.ok(seen.has('another-plugin'));
    ports.apply = apply;
    assert.equal((await reconcile([engine], ports))[0].status, ambiguous ? 'removed' : 'installed');
    assert.equal(items.has(engine.id), !ambiguous);
  }
  const h = harness();
  h.ports.apply = async (r, previous, check, cancelUnplaced) => {
    h.items.set(r.id, current(r));
    return cancelUnplaced();
  };
  assert.equal((await reconcile([engine],h.ports))[0].status,'failed');
  assert.equal(h.seen.has(engine.id),true);
  h.items.delete(engine.id);
  assert.equal((await reconcile([engine],h.ports))[0].status,'removed');
});

test('stale approval, replacement and disable during inspection abort the update before any write', async () => {
  for (const change of [{revision:'new'}, {instance:'new'}, {enabled:false}, {digest:'f'.repeat(64)}, {approved:false}]) {
    const {items, ports, calls} = harness();
    items.set(engine.id, previous());
    ports.inspect = async r => { Object.assign(items.get(r.id), change); return r; };
    assert.equal((await reconcile([engine], ports))[0].status, 'failed');
    assert.equal(calls.length, 0);
  }
});

test('owner changes and corrupt receipt state stop the pass without installing or exposing anything', async () => {
  for (const field of ['inspect','writeSeen','apply']) {
    const h = harness();
    h.ports[field] = async (r, _previous, check) => { h.switchOwner(); check?.(); return r; };
    await assert.rejects(reconcile([engine, history], h.ports), /changed/);
    assert.equal(h.calls.length, 0);
  }
  for (const seen of [null,'bridge-codex',{},['../../unknown'],[7],Array(513).fill('a')]) {
    const {calls, ports} = harness();
    ports.readSeen = async () => seen;
    await assert.rejects(reconcile([engine], ports));
    assert.equal(calls.length, 0);
  }
  const {calls, ports} = harness();
  ports.writeSeen = async () => { throw Error('disk-full'); };
  assert.equal((await reconcile([engine], ports))[0].status,'failed');
  assert.equal(calls.length,0);
});
