// Materialize only the pinned public source. Never run a push or reuse a user's checkout.
import { execFileSync } from 'node:child_process';
import { existsSync, mkdirSync, lstatSync, copyFileSync, readFileSync, constants } from 'node:fs';
import { fileURLToPath } from 'node:url';
import path from 'node:path';

const source = 'https://github.com/makecindy/cindy.git';
const revision = '5703027da876b87484cb7f8fc37086b9fae8e332';
const expectedTree = '958ac619b956c8e2c05cce01991a655453e1079b';
const root = fileURLToPath(new URL('../.work/', import.meta.url));
const patch = fileURLToPath(new URL('./bridge-personal.patch', import.meta.url));
const dest = path.join(root, 'cindy-100');
const env = { ...process.env, GIT_LFS_SKIP_SMUDGE: '1' };
for (const key of ['GIT_DIR', 'GIT_INDEX_FILE', 'GIT_WORK_TREE', 'GIT_COMMON_DIR']) delete env[key];
function git(...args) {
  return execFileSync('git', ['-C', dest, ...args], { env, encoding: 'utf8' }).trim();
}

mkdirSync(root, { recursive: true });
if (lstatSync(root).isSymbolicLink()) throw Error('Refusing a symlinked work directory');
const fresh = !existsSync(dest);
if (fresh) {
  execFileSync('git', [
    'clone', '--depth', '1', '--single-branch', '--branch', 'v0.1.184',
    '--no-checkout', '--config', 'remote.origin.pushurl=disabled://upstream-read-only',
    source, dest,
  ], { env, stdio: 'inherit' });
}
if (lstatSync(dest).isSymbolicLink() || !existsSync(path.join(dest, '.git'))
    || git('rev-parse', 'HEAD') !== revision
    || git('config', '--get', 'remote.origin.url') !== source
    || git('remote', 'get-url', '--push', '--all', 'origin') !== 'disabled://upstream-read-only') {
  throw Error('Unexpected checkout or upstream revision. Existing files were left alone.');
}
const sdk = 'apps/desktop/src/shared/crush-plugins';
const sdkInputs = ['extensions.mjs', 'extensions.d.mts', 'releases.mjs', 'releases.d.mts', 'component-revisions.json']
  .map(name => ({
    input: fileURLToPath(new URL(name === 'component-revisions.json' ? './' + name : '../packages/plugin-sdk/' + name, import.meta.url)),
    file: sdk + '/' + name,
  }));
if (fresh) {
  git('checkout', '--detach', revision);
  git('apply', '--check', '--index', '--unidiff-zero', patch);
  git('apply', '--index', '--unidiff-zero', patch);
  mkdirSync(path.join(dest, sdk), { recursive: true });
  for (const {input, file} of sdkInputs) {
    const baseline = file.endsWith('/component-revisions.json')
      ? fileURLToPath(new URL('./post-104/component-102.json', import.meta.url)) : input;
    copyFileSync(baseline, path.join(dest, file), constants.COPYFILE_EXCL);
    git('add', '--', file);
  }
  const portrait = 'apps/desktop/src/renderer/assets/bot-presets/crush.png';
  const portraitSrc = fileURLToPath(new URL('../assets/crush.png', import.meta.url));
  copyFileSync(portraitSrc, path.join(dest, portrait), constants.COPYFILE_EXCL);
  git('add', '--', portrait);
  for (const rel of [
    'apps/desktop/resources/icon.png',
    'apps/desktop/cindy-updater/src-tauri/icons/icon.png',
    'apps/desktop/resources/icon-dock.png',
    'apps/desktop/resources/companion-preset-avatars/cindy.png',
    'apps/desktop/native/agent-island/mascots/cindy.png',
  ]) {
    copyFileSync(portraitSrc, path.join(dest, rel));
    git('add', '--', rel);
  }
  const trayIcon = 'apps/desktop/resources/crush-tray.png';
  copyFileSync(fileURLToPath(new URL('../assets/crush-tray.png', import.meta.url)),
    path.join(dest, trayIcon), constants.COPYFILE_EXCL);
  git('add', '--', trayIcon);
  for (const mode of ['light', 'dark']) {
    const rel = `apps/desktop/native/menubar/wordmark-${mode}.png`;
    copyFileSync(fileURLToPath(new URL(`../assets/menubar/wordmark-${mode}.png`, import.meta.url)),
      path.join(dest, rel));
    git('add', '--', rel);
  }
  const desktopArtwork = 'packages/maker-shared/app-icons/crush';
  mkdirSync(path.join(dest, desktopArtwork), { recursive: true });
  for (const icon of ['mark-light', 'mark-dark', 'wordmark-light', 'wordmark-dark', 'cat']) {
    const rel = `apps/desktop/resources/app-icons/${icon}.png`;
    copyFileSync(fileURLToPath(new URL(`../assets/app-icons/${icon}.png`, import.meta.url)),
      path.join(dest, rel));
    const master = `${desktopArtwork}/${icon}.png`;
    copyFileSync(path.join(dest, rel), path.join(dest, master), constants.COPYFILE_EXCL);
    git('add', '--', master);
    git('add', '--', rel);
  }
  const scenes = 'apps/desktop/src/renderer/assets/wallpapers/bridge';
  mkdirSync(path.join(dest, scenes), { recursive: true });
  for (const name of ['salt-silk', 'amber-crossing', 'wind-line', 'tide-glass', 'orchid', 'lapis', 'green-river', 'snow-pines', 'riviera', 'after-hours', 'alpine', 'islands', 'eclipse', 'astronomer', 'blue-orbit', 'hour-of-moss']) {
    copyFileSync(fileURLToPath(new URL('../assets/wallpapers/' + name + '.png', import.meta.url)),
      path.join(dest, scenes, name + '.png'), constants.COPYFILE_EXCL);
    git('add', '--', scenes + '/' + name + '.png');
  }
  if (git('write-tree') !== '136e47c58d7498b64785adce7ecad5429d29f706') throw Error('Wrong patch parent');
  {
    const fix = fileURLToPath(new URL('./post-100/remote-control-title.patch', import.meta.url));
    git('apply', '--check', '--index', fix);
    git('apply', '--index', fix);
    git('diff', '--cached', '--check', '136e47c58d7498b64785adce7ecad5429d29f706');
  }
  if (git('write-tree') !== '1dec374ae2506729a28263f3b71538274247e7e4') throw Error('Wrong patch parent');
  {
    const fix = fileURLToPath(new URL('./post-100/direct-ready.patch', import.meta.url));
    git('apply', '--check', '--index', fix);
    git('apply', '--index', fix);
    git('diff', '--cached', '--check', '1dec374ae2506729a28263f3b71538274247e7e4');
  }
  if (git('write-tree') !== '5cfa6688913b04684553875d6f1fff8ff5afb3fc') throw Error('Wrong patch parent');
  {
    const fix = fileURLToPath(new URL('./post-100/direct-grant.patch', import.meta.url));
    git('apply', '--check', '--index', fix);
    git('apply', '--index', fix);
    git('diff', '--cached', '--check', '5cfa6688913b04684553875d6f1fff8ff5afb3fc');
  }
  if (git('write-tree') !== '59fb9c0d39a81c4085ed0feb65b2b92d965346fc') throw Error('Wrong patch parent');
  {
    const fix = fileURLToPath(new URL('./post-100/display-selection.patch', import.meta.url));
    git('apply', '--check', '--index', fix);
    git('apply', '--index', fix);
    git('diff', '--cached', '--check', '59fb9c0d39a81c4085ed0feb65b2b92d965346fc');
  }
  if (git('write-tree') !== '30b26e902f79a70876a77bc60bf9b0358ad29e38') throw Error('Wrong patch parent');
  {
    const fix = fileURLToPath(new URL('./post-100/x11-lock.patch', import.meta.url));
    git('apply', '--check', '--index', fix);
    git('apply', '--index', fix);
    git('diff', '--cached', '--check', '30b26e902f79a70876a77bc60bf9b0358ad29e38');
  }
  if (git('write-tree') !== 'b0965633c5b3927e6bd94dae0480736d8a5e9de7') throw Error('Wrong preview parent');
  {
    const fix = fileURLToPath(new URL('./post-101/search-title-tests.patch', import.meta.url));
    git('apply', '--check', '--index', '--whitespace=error-all', fix);
    git('apply', '--index', '--whitespace=error-all', fix);
    git('diff', '--cached', '--check', 'b0965633c5b3927e6bd94dae0480736d8a5e9de7');
  }
  if (git('write-tree') !== '16b75b68583eaaa5388d154742d7d32f3c95b679') throw Error('Wrong preview parent');
  {
    const fix = fileURLToPath(new URL('./post-101/search-title.patch', import.meta.url));
    git('apply', '--check', '--index', '--whitespace=error-all', fix);
    git('apply', '--index', '--whitespace=error-all', fix);
    git('diff', '--cached', '--check', '16b75b68583eaaa5388d154742d7d32f3c95b679');
  }
  if (git('write-tree') !== 'b3976965679cb764078baeea384fcea586ab0e85') throw Error('Wrong preview parent');
  {
    const fix = fileURLToPath(new URL('./post-101/fallback-checks.patch', import.meta.url));
    git('apply', '--check', '--index', '--whitespace=error-all', fix);
    git('apply', '--index', '--whitespace=error-all', fix);
    git('diff', '--cached', '--check', 'b3976965679cb764078baeea384fcea586ab0e85');
  }
  if (git('write-tree') !== 'c8109af55fa98ec851810e6447c4dc78ff4368d9') throw Error('Wrong preview parent');
  {
    const fix = fileURLToPath(new URL('./post-101/team-device-tests.patch', import.meta.url));
    git('apply', '--check', '--index', '--whitespace=error-all', fix);
    git('apply', '--index', '--whitespace=error-all', fix);
    git('diff', '--cached', '--check', 'c8109af55fa98ec851810e6447c4dc78ff4368d9');
  }
  if (git('write-tree') !== '5ed5c79c392689c4381f1755a9801b00d7b50002') throw Error('Wrong preview parent');
  {
    const fix = fileURLToPath(new URL('./post-101/team-device.patch', import.meta.url));
    git('apply', '--check', '--index', '--whitespace=error-all', fix);
    git('apply', '--index', '--whitespace=error-all', fix);
    git('diff', '--cached', '--check', '5ed5c79c392689c4381f1755a9801b00d7b50002');
  }
  if (git('write-tree') !== '7feb7ef070e933f154178def7dbaf7b96c53fb96') throw Error('Wrong preview parent');
  {
    const fix = fileURLToPath(new URL('./post-101/reaction-count-tests.patch', import.meta.url));
    git('apply', '--check', '--index', '--whitespace=error-all', fix);
    git('apply', '--index', '--whitespace=error-all', fix);
    git('diff', '--cached', '--check', '7feb7ef070e933f154178def7dbaf7b96c53fb96');
  }
  if (git('write-tree') !== '2e2ff6c7ae9e32f99e4430912c73553e2a1cf49b') throw Error('Wrong preview parent');
  {
    const fix = fileURLToPath(new URL('./post-101/reaction-count.patch', import.meta.url));
    git('apply', '--check', '--index', '--whitespace=error-all', fix);
    git('apply', '--index', '--whitespace=error-all', fix);
    git('diff', '--cached', '--check', '2e2ff6c7ae9e32f99e4430912c73553e2a1cf49b');
  }
  if (git('write-tree') !== '91a1177fc9913457c10cbad678551b1a6b70ac70') throw Error('Wrong 1.0.2 baseline');
  const daily = fileURLToPath(new URL('./post-104/daily.patch', import.meta.url));
  git('apply', '--check', '--index', '--whitespace=error-all', daily);
  git('apply', '--index', '--whitespace=error-all', daily);
  if (git('write-tree') !== '42ffb15a9f957b7205a3a9bd8a7c4933b2602ccb') throw Error('Wrong 1.0.4 baseline');
  for (const name of ['ui.patch', 'access.patch']) {
    const fix = fileURLToPath(new URL('./post-105/' + name, import.meta.url));
    git('apply', '--check', '--index', '--whitespace=error-all', fix);
    git('apply', '--index', '--whitespace=error-all', fix);
  }
}
for (const {input, file} of sdkInputs) {
  const target = path.join(dest, file);
  if (!lstatSync(target).isFile() || !readFileSync(input).equals(readFileSync(target)))
    throw Error('Plugin SDK differs from verified desktop tree: ' + file);
}
if (git('write-tree') !== expectedTree || git('diff', '--name-only')) {
  throw Error('Source differs from the tested Bridge tree. No local changes were reset.');
}
console.log('Verified Bridge source', expectedTree, dest);
