import { spawnSync } from 'node:child_process';
import { join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { audit, targets } from './license-sbom.mjs';
import { windowsFrontendPath } from './release-preflight.mjs';

const root = fileURLToPath(new URL('../', import.meta.url));
const args = process.argv.slice(2);
const env = { ...process.env };
delete env.TAURI_CONFIG;

function runNode(script, options) {
  const result = spawnSync(process.execPath, [script, ...options], { cwd: root, stdio: 'inherit', env });
  if (result.error) throw result.error;
  return result.status ?? 1;
}

function releaseFrontend() {
  const dir = env.BRIDGE_RELEASE_FRONTEND_DIR;
  const target = env.CARGO_TARGET_DIR;
  if (!dir || !target || resolve(dir) !== join(resolve(target), 'bridge-frontend-dist')) {
    throw new Error('Release frontend output must be in the dedicated Cargo target directory');
  }
  return resolve(dir);
}

if (args.length === 1 && args[0] === '--release-frontend') {
  const dist = releaseFrontend();
  process.exitCode = runNode(join(root, 'node_modules', 'typescript', 'bin', 'tsc'), ['--noEmit']) ||
    runNode(join(root, 'node_modules', 'vite', 'bin', 'vite.js'), ['build', '--outDir', dist, '--emptyOutDir']);
} else {
  const host = targets[process.platform]?.[process.arch];
  // 短参数可以连写（`-vc <json>`、`-dt <triple>` 会被 tauri-cli 展开成 `-v -c …`）：簇里带 c/b/t/f/r 的一律拦下。
  if (!host || args.some((arg) =>
    /^(--(?:config|bundles|target|runner|features)(?:=|$)|-[A-Za-z]*[cbtfr]|--$)/.test(arg))) {
    throw new Error('使用当前平台的审核配置打包，可另选 --debug 或 --no-bundle');
  }
  const offline = env.CARGO_NET_OFFLINE === 'true';
  const evidence = audit([host], offline);
  console.log('License audit passed for', host, evidence.cargo[host].length, evidence.npm.length);
  const config = {};
  if (process.platform === 'win32' && env.BRIDGE_RELEASE_LOCAL_TOOLS === '1') {
    config.bundle = { useLocalToolsDir: true };
  }
  if (env.BRIDGE_RELEASE_FRONTEND_DIR) {
    const dist = releaseFrontend();
    config.build = {
      frontendDist: process.platform === 'win32' ? windowsFrontendPath(join(root, 'src-tauri'), dist) : dist,
      beforeBuildCommand: 'node scripts/package.mjs --release-frontend',
    };
  }
  delete env.BRIDGE_RELEASE_LOCAL_TOOLS;
  const configArgs = Object.keys(config).length ? ['--config', JSON.stringify(config)] : [];
  process.exitCode = runNode(join(root, 'node_modules', '@tauri-apps', 'cli', 'tauri.js'), [
    'build', ...configArgs, ...args, '--', '--locked',
  ]);
}
