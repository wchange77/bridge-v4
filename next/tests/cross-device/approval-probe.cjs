// Build a standalone probe from the same approval and ledger code as the desktop.
'use strict';
const {createRequire} = require('node:module');
const path = require('node:path');

// macOS can add a paired ._ metadata entry on the external test volume.
// Only the matching companion of a real, correctly named lock is metadata.
function approvalDatabases(names, platform) {
  const matching = names.filter(name => name.endsWith('.sqlite'));
  const databases = new Set(matching.filter(name => /^[a-f0-9]{64}\.sqlite$/.test(name)));
  for (const name of matching) {
    if (databases.has(name)) continue;
    if (platform === 'darwin' && name.startsWith('._') && databases.has(name.slice(2))) continue;
    throw new Error('Unexpected approval lock file');
  }
  return [...databases].sort();
}

async function probe(databases) {
  const assert = require('node:assert/strict');
  const fs = require('node:fs');
  const os = require('node:os');
  const path = require('node:path');
  const {spawnSync} = require('node:child_process');
  const {acquireApprovalLockSync, withApprovalLock} = require('./cindy-brain/ghostApprovalLock.ts');
  const {LedgerBusy} = require('./plugin-market/ledgerWriteLock.ts');

  const base = fs.realpathSync.native(process.cwd());
  assert.equal(fs.realpathSync.native(os.tmpdir()), base);
  assert.equal(fs.realpathSync.native(os.homedir()), base);
  assert.match(path.basename(base), /^crush-public-[a-z0-9_-]+$/i);
  const work = path.join(base, '审批记录');
  const roots = {upper: path.join(work, 'Receipts'), lower: path.join(work, 'receipts')};
  if (base.startsWith('/private/var/')) {
    const alias = base.slice('/private'.length);
    if (fs.existsSync(alias) && fs.realpathSync.native(alias) === base) {
      roots.alias = path.join(alias, '审批记录', 'Receipts');
    }
  }
  const id = 'approval-one';
  if (process.argv.length > 2) {
    const name = process.argv[2];
    assert.ok(Object.hasOwn(roots, name));
    try {
      const lease = acquireApprovalLockSync(roots[name], id);
      lease[Symbol.dispose]();
      console.log('acquired');
    } catch (error) {
      if (!(error instanceof LedgerBusy)) throw error;
      console.log('busy');
    }
    return;
  }
  function contender(name, expected) {
    const result = spawnSync(process.execPath, [__filename, name], {encoding: 'utf8', timeout: 10000});
    assert.equal(result.status, 0);
    assert.equal(result.stdout.trim(), expected);
  }
  fs.mkdirSync(work);
  const dir = path.join(work, '.plugin-approval-locks');
  const checkFiles = (...ids) => {
    const files = databases(fs.readdirSync(dir), process.platform);
    const expected = ids.map(key => require('node:crypto').createHash('sha256')
      .update('receipts\0' + key).digest('hex') + '.sqlite').sort();
    assert.deepEqual(files, expected);
    for (const file of files) assert.ok(fs.lstatSync(path.join(dir, file)).isFile());
  };
  const owner = acquireApprovalLockSync(roots.upper, id);
  let folded;
  try {
    if (process.platform !== 'win32') assert.equal(fs.statSync(dir).mode & 0o777, 0o700);
    assert.equal(fs.existsSync(roots.upper), false);
    fs.mkdirSync(roots.lower);
    folded = fs.existsSync(roots.upper);
    for (const [name, root] of Object.entries(roots)) {
      assert.throws(() => acquireApprovalLockSync(root, id), LedgerBusy);
      contender(name, 'busy');
    }
    checkFiles(id);
    // An unrelated request must still be admitted.
    const separate = acquireApprovalLockSync(roots.lower, 'approval-two');
    separate[Symbol.dispose]();
    checkFiles(id, 'approval-two');
  } finally {
    owner[Symbol.dispose]();
  }
  contender('lower', 'acquired');
  let visits = 0;
  await withApprovalLock(roots.upper, id, async () => {
    await withApprovalLock(roots.lower, id, async () => {
      visits++;
      contender('lower', 'busy');
    });
  });
  assert.equal(visits, 1);
  contender('upper', 'acquired');
  checkFiles(id, 'approval-two');
  console.log('APPROVAL_LOCK_OK', process.platform, process.version,
    folded ? 'case-insensitive' : 'case-sensitive', roots.alias ? 'alias' : 'direct',
    'same-process cross-process separate-id reentrant released');
}

async function build(root = process.env.CINDY_SOURCE || path.join(__dirname, '../../.work/cindy-100')) {
  const esbuild = createRequire(path.resolve(root, 'package.json'))('esbuild');
  const result = await esbuild.build({
    // Keep esbuild's relative module names independent of the caller's directory.
    absWorkingDir: path.resolve(__dirname, '../..'),
    stdin: {
      contents: '(' + probe.toString() + ')(' + approvalDatabases.toString() + ').catch(error=>{console.error("APPROVAL_LOCK_FAILED",error.code||error.name);process.exitCode=1;});',
      resolveDir: path.resolve(root, 'apps/desktop/src/main'),
    },
    platform: 'node', target: 'node20', bundle: true, format: 'cjs', write: false, legalComments: 'none',
  });
  return result.outputFiles[0].text;
}

if (require.main === module) build().then(source => process.stdout.write(source));
module.exports = {build, approvalDatabases};
