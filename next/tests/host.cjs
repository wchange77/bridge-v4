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
      'agents/bridge-agy', 'agents/bridge-claude', 'agents/bridge-deepseek',
      'agents/bridge-gemini', 'history/bridge-history', 'vessel/bridge-vessel',
    ];
    for (const folder of expected) {
      const manifest = require(path.join(base, 'plugins', folder, 'ghost.json'));
      assert.match(manifest.name, /^crush /);
      const file = path.join(base, 'out', manifest.id.replace('bridge-', 'crush-') + '-' + manifest.version + '.crush');
      const inspection = check(await mgr.inspect(file));
      check(await mgr.install(file, {
        namespace: null, installOrigin: 'manual', expectedPackageSha256: inspection.packageSha256,
        approvedHarnesses: manifest.harnesses?.map(h => h.id),
      }));
    }
    const all = mgr.list();
    assert.deepEqual(all.map(g => g.manifest.id).sort(), expected.map(f => path.basename(f)).sort());
    assert(all.every(g => g.enabled && g.manifest.launch === 'on-demand'));
    assert.equal(all.flatMap(g => g.manifest.harnesses || []).length, 3);
    for (const g of all) {
      for (const tool of g.manifest.tools || []) {
        assert.deepEqual(g.manifest.mcpApps.ui.tools[tool.name].visibility, ['app']);
      }
      const id = getId(g);
      check(await mgr.setEnabled(id, false));
      mgr.disposeNotificationIndex();
      mgr = make();
      assert.equal(mgr.list().length, 6);
      assert.deepEqual(mgr.list().filter(x => !x.enabled).map(getId), [id]);
      check(await mgr.setEnabled(id, true));
    }
    for (const g of all) check(await mgr.uninstall(getId(g)));
    assert.equal(mgr.list().length, 0);
    console.log('PASS all six packages together, independent enable/disable, reload and uninstall');
  } finally {
    mgr.disposeNotificationIndex();
    fs.rmSync(dir, { recursive: true, force: true });
  }
}
run().catch(err => { console.error(err); process.exitCode = 1; });
