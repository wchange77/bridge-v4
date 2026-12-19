// Use a fresh local GhostManager. No writes to an installed app or real plugin store.
const assert = require('node:assert/strict');
const path = require('node:path');
const fs = require('node:fs');
const { createRequire } = require('node:module');
const base = path.resolve(__dirname, '..');
const repo = process.env.CINDY_SOURCE || path.resolve(base, '.work/cindy-100');
const load = createRequire(path.join(repo, 'package.json'));
load('tsx/cjs');
const { GhostManager } = load('./apps/desktop/src/main/cindy-brain/GhostManager.ts');
const { runGhostSnapshotWorkerRequest } = load('./apps/desktop/src/main/cindy-brain/ghostSnapshotWorkerProcess.ts');
const { installedGhostPhysicalRelId: getId } = load('./apps/desktop/src/shared/pluginIdentity.ts');
const {describeGhost, areaOf} = require('../packages/plugin-sdk/extensions.mjs');
const market = process.argv[2] === '--market-fixture' ? path.resolve(process.argv[3]) : undefined;
const dir = fs.mkdtempSync(path.join(market || require('node:os').tmpdir(), 'crush-host-'));
const make = () => new GhostManager({
  getRootDir: () => path.join(dir, 'ghosts'),
  getLocale: () => 'zh-CN',
  onChanged: () => {},
  mutateSnapshot: async ({ parentDir, ...operation }) => runGhostSnapshotWorkerRequest(operation, parentDir),
});
function check(result) {
  assert(!result?.rejection, result?.rejection?.reason);
  return result;
}
async function inspectMarket(mgr, root) {
  const entries = JSON.parse(fs.readFileSync(path.join(root, 'input.json'), 'utf8'));
  const summary = {packages: 0, resident: 0, onDemand: 0, workers: 0, residentWorkers: 0, tools: 0, minimum: 0, classes:{}};
  const expected = [];
  for (const entry of entries) {
    assert.match(entry.id, /^crush-[a-z0-9][a-z0-9-]{0,62}$/);
    const file = path.join(root, entry.id + '.crush');
    const inspection = await mgr.inspect(file);
    assert(!inspection.rejection, entry.id + ' rejected by inspector: ' + inspection.rejection?.code);
    assert.equal(inspection.packageSha256, entry.digest);
    const extension = describeGhost(inspection.manifest);
    assert.equal(extension.id, entry.id);
    assert.equal(extension.version, entry.version);
    assert.equal(extension.tools.length, entry.tools);
    summary.packages++;
    summary[extension.launch === 'resident' ? 'resident' : 'onDemand']++;
    summary.workers += Number(!!extension.worker);
    summary.residentWorkers += Number(extension.worker === 'resident');
    summary.tools += extension.tools.length;
    summary.minimum += Number(!!extension.minimum);
    summary.classes[extension.kind] = (summary.classes[extension.kind] || 0) + 1;
    // Never attach a runtime or register a tool. Only exercise disk placement.
    const result = await mgr.install(file, {namespace: 'local', installOrigin:'manual',
      expectedPackageSha256: entry.digest, initiallyEnabled: false});
    assert(!result.rejection, entry.id + ' rejected by installer: ' + result.rejection?.code);
    assert.notEqual(areaOf(entry.id), 'other', 'Missing marketplace category for ' + entry.id);
    expected.push(entry.id);
  }
  const list = () => {
    const roster = mgr.list();
    assert.deepEqual(roster.map(g => g.manifest.id).sort(), expected.slice().sort());
    assert(roster.every(g => !g.enabled));
    return roster;
  };
  list();
  mgr.disposeNotificationIndex();
  mgr = make();
  try {
    for (const g of list()) check(await mgr.uninstall(getId(g)));
    assert.equal(mgr.list().length, 0);
  } finally { mgr.disposeNotificationIndex(); }
  console.log('PASS inactive catalog placement, reload and uninstall', JSON.stringify(summary));
}
async function run() {
  let mgr = make();
  try {
    if (market) return await inspectMarket(mgr, market);
    const expected = [
      'agents/bridge-agy', 'agents/bridge-claude', 'agents/bridge-codex', 'agents/bridge-deepseek',
      'agents/bridge-gemini', 'history/bridge-history', 'vessel/bridge-vessel',
    ];
    const files = fs.readFileSync(path.join(base, 'out', 'SHA256SUMS'), 'utf8').trim().split(/\r?\n/);
    if (files.some(row => row.includes('  crush-net-kit-'))) expected.push('net-kit/src');
    assert.equal(files.length, expected.length);
    const expectedIds = [];
    for (const folder of expected) {
      const manifest = require(path.join(base, 'plugins', folder, 'ghost.json'));
      expectedIds.push(manifest.id);
      assert.match(manifest.name, /^crush /i);
      const file = path.join(base, 'out', manifest.id.replace('bridge-', 'crush-') + '-' + manifest.version + '.crush');
      const inspection = check(await mgr.inspect(file));
      const extension = describeGhost(inspection.manifest);
      assert.equal(extension.id, manifest.id);
      assert.notEqual(areaOf(extension.id), 'other');
      assert.equal(extension.launch, 'on-demand');
      assert.equal(extension.health, 'passive');
      assert(files.includes(inspection.packageSha256 + '  ' + path.basename(file)));
      check(await mgr.install(file, {
        namespace: null, installOrigin: 'manual', expectedPackageSha256: inspection.packageSha256,
        approvedHarnesses: manifest.harnesses?.map(h => h.id),
        uiCapabilityApproved: !!manifest.mcpApps,
      }));
    }
    const all = mgr.list();
    assert.deepEqual(all.map(g => g.manifest.id).sort(), expectedIds.sort());
    assert(all.every(g => g.enabled && g.manifest.launch === 'on-demand'));
    assert.equal(all.flatMap(g => g.manifest.harnesses || []).length, 4);
    for (const g of all) {
      for (const tool of g.manifest.tools || []) {
        const declared = g.manifest.mcpApps?.ui?.tools?.[tool.name];
        if (g.manifest.id === 'crush-net-kit') {
          if (['net_doctor', 'net_verify', 'net_fleet_probe'].includes(tool.name))
            assert.deepEqual(declared?.visibility, ['model', 'app']);
          else assert.equal(declared, undefined);
        } else assert.deepEqual(declared?.visibility, ['app']);
      }
      const id = getId(g);
      check(await mgr.setEnabled(id, false));
      mgr.disposeNotificationIndex();
      mgr = make();
      assert.equal(mgr.list().length, expected.length);
      assert.deepEqual(mgr.list().filter(x => !x.enabled).map(getId), [id]);
      check(await mgr.setEnabled(id, true));
    }
    for (const g of all) check(await mgr.uninstall(getId(g)));
    assert.equal(mgr.list().length, 0);
    const optional = path.join(base, 'out/optional/crush-pi-1.0.0.crush');
    const info = check(await mgr.inspect(optional));
    assert.equal(info.manifest.id, 'crush-pi');
    assert(!info.manifest.node && !info.manifest.harnesses);
    check(await mgr.install(optional, {namespace:null,installOrigin:'manual',expectedPackageSha256:info.packageSha256}));
    const pi = getId(mgr.list()[0]);
    check(await mgr.setEnabled(pi, false));
    mgr.disposeNotificationIndex();
    mgr = make();
    assert.equal(mgr.list()[0].enabled, false);
    check(await mgr.setEnabled(pi, true));
    check(await mgr.uninstall(pi));
    assert.equal(mgr.list().length, 0);
    console.log('PASS', expected.length, 'packages together, independent enable/disable, reload and uninstall');
  } finally {
    mgr.disposeNotificationIndex();
    fs.rmSync(dir, { recursive: true, force: true });
  }
}
run().catch(err => { console.error(err); process.exitCode = 1; });
