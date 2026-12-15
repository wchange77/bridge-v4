// Use a fresh local GhostManager. No writes to an installed app or real plugin store.
const assert = require('node:assert/strict');
const path = require('node:path');
const fs = require('node:fs');
const { createRequire } = require('node:module');
const base = path.resolve(__dirname, '..');
const repo = process.env.CINDY_SOURCE || path.resolve(base, '.work/cindy');
const load = createRequire(path.join(repo, 'package.json'));
load('tsx/cjs');
const { GhostManager } = load('./apps/desktop/src/main/cindy-brain/GhostManager.ts');
const { runGhostSnapshotWorkerRequest } = load('./apps/desktop/src/main/cindy-brain/ghostSnapshotWorkerProcess.ts');
const { installedGhostPhysicalRelId: getId } = load('./apps/desktop/src/shared/pluginIdentity.ts');
const dir = fs.mkdtempSync(path.join(__dirname, '.host-'));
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
async function run() {
  let mgr = make();
  try {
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
