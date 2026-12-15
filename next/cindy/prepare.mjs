// Materialize only the pinned public source. Never run a push or reuse a user's checkout.
import { execFileSync } from 'node:child_process';
import { existsSync, mkdirSync, lstatSync, copyFileSync, constants } from 'node:fs';
import { fileURLToPath } from 'node:url';
import path from 'node:path';

const source = 'https://github.com/makecindy/cindy.git';
const revision = '3e89db93f0de7f7400e54e945eeb07fbd4836e9a';
const expectedTree = '09a64c0c4ae0147708de1e53f2dfe78f0d6dd7c0';
const root = fileURLToPath(new URL('../.work/', import.meta.url));
const patch = fileURLToPath(new URL('./bridge-personal.patch', import.meta.url));
const dest = path.join(root, 'cindy');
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
    'clone', '--depth', '1', '--single-branch', '--branch', 'v0.1.174',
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
if (fresh) {
  git('checkout', '--detach', revision);
  git('apply', '--check', '--index', '--unidiff-zero', patch);
  git('apply', '--index', '--unidiff-zero', patch);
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
}
if (git('write-tree') !== expectedTree || git('diff', '--name-only')) {
  throw Error('Source differs from the tested Bridge tree. No local changes were reset.');
}
console.log('Verified Bridge source', expectedTree, dest);
