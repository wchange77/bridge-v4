import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { existsSync, readFileSync, readdirSync } from 'node:fs';
import { join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = fileURLToPath(new URL('../', import.meta.url));
const backend = join(root, 'src-tauri');
const readJson = (file) => JSON.parse(readFileSync(file, 'utf8'));
const sha256 = (file) => createHash('sha256').update(readFileSync(file)).digest('hex');
export const targets = {
  linux: { x64: 'x86_64-unknown-linux-gnu' },
  darwin: { x64: 'x86_64-apple-darwin', arm64: 'aarch64-apple-darwin' },
  win32: { x64: 'x86_64-pc-windows-msvc' },
};
export const releaseTargets = Object.values(targets).flatMap(Object.values).concat('x86_64-pc-windows-gnu');
const accepted = new Set([
  '0BSD', 'Apache-2.0', 'BSD-2-Clause', 'BSD-3-Clause', 'BSL-1.0', 'CC0-1.0',
  'CDLA-Permissive-2.0', 'ISC', 'MIT', 'MIT-0', 'MPL-2.0', 'Unicode-3.0',
  'Unlicense', 'Zlib', 'LLVM-exception',
]);
const gpl = /\b(?:[AL]?GPL(?:v?\d+)?|GNU(?: Affero| Lesser| Library)? General Public License)\b/i;

export function license(name, value) {
  if (typeof value !== 'string' || !value || gpl.test(value)) {
    throw new Error('Missing or GPL-family license: ' + name);
  }
  const terms = value.split(/[\s()/]+/).filter(Boolean);
  if (!terms.some((part) => accepted.has(part)) ||
      terms.some((part) => !accepted.has(part) && !['AND', 'OR', 'WITH'].includes(part))) {
    throw new Error('Unreviewed license expression: ' + name + ' [' + value + ']');
  }
  return value;
}

function config() {
  const audited = ['tauri.conf.json', 'tauri.linux.conf.json', 'tauri.windows.conf.json'];
  const files = readdirSync(backend).filter((name) => /^(tauri.*\.json5?$|Tauri.*\.toml$)/.test(name));
  assert.deepEqual(files.sort(), audited, 'Review any new Tauri bundle configuration');
  const [base, linux, windows] = audited.map((name) => readJson(join(backend, name)));
  assert.deepEqual(base.bundle, { active: true, targets: 'all', icon: ['icons/icon.png', 'icons/icon.ico', 'icons/icon.icns'] });
  assert.deepEqual(base.build, {
    beforeDevCommand: 'npm run dev', beforeBuildCommand: 'npm run build',
    devUrl: 'http://127.0.0.1:1420', frontendDist: '../dist', features: ['native-ui'],
  });
  assert.deepEqual(linux, { bundle: { targets: ['deb'] } });
  assert.deepEqual(windows, { bundle: { windows: { webviewInstallMode: { type: 'skip' } } } });
  assert(!existsSync(join(root, 'public')), 'Review Vite public resources before packaging');
  return { base: base.bundle, linux: linux.bundle, windows: windows.bundle };
}

function cargo(target, offline) {
  const result = spawnSync('cargo', [
    'metadata', '--locked', ...(offline ? ['--offline'] : []),
    '--features', 'native-ui', '--filter-platform', target, '--format-version', '1',
  ], { cwd: backend, encoding: 'utf8', maxBuffer: 16 * 1024 * 1024, timeout: 120_000 });
  if (result.error) throw result.error;
  if (result.status !== 0) throw new Error('Cargo metadata failed for ' + target + '\n' + result.stderr);
  const metadata = JSON.parse(result.stdout);
  const { name, version } = metadata.packages.find((pkg) => pkg.id === metadata.resolve.root);
  const packages = metadata.packages.filter((pkg) => pkg.id !== metadata.resolve.root).map((pkg) => ({
    name: pkg.name, version: pkg.version, license: license(pkg.name, pkg.license),
  })).sort((a, b) => (a.name + a.version).localeCompare(b.name + b.version));
  return { project: { name, version }, packages };
}

export function audit(platforms, offline) {
  const bundle = config();
  const cage = readJson(join(root, 'cage-release.json'));
  const npm = Object.entries(readJson(join(root, 'package-lock.json')).packages)
    .filter(([location]) => location)
    .map(([location, pkg]) => ({
      name: location, version: pkg.version, license: license(location, pkg.license),
    }));
  const graphs = platforms.map((target) => [target, cargo(target, offline)]);
  const project = graphs[0][1].project;
  for (const [, graph] of graphs) assert.deepEqual(graph.project, project);
  return {
    schema: 1,
    violations: 0,
    project,
    bundle,
    locks: {
      cargo_sha256: sha256(join(backend, 'Cargo.lock')),
      npm_sha256: sha256(join(root, 'package-lock.json')),
    },
    cargo: Object.fromEntries(graphs.map(([target, graph]) => [target, graph.packages])),
    npm,
    bundled_cage: [],
    excluded_cage: { release: cage.release, assets: Object.values(cage.assets) },
  };
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const args = process.argv.slice(2);
  assert(args.every((arg) => ['--offline', '--self-test'].includes(arg)), 'Unknown audit argument');
  if (args.includes('--self-test')) {
    for (const value of ['GPL', 'GPL-1.0+', 'GPL-2.0-only', 'GPL-2.0-or-later',
      'GPL-3.0-only', 'GPL-3.0-or-later', 'GPLv2', 'GNU General Public License',
      'LGPL-2.1-only', 'AGPL-3.0', 'AGPL-3.0-only', 'MIT OR LGPL-3.0']) {
      assert.throws(() => license('fixture', value));
    }
    assert.throws(() => license('fixture', null));
    assert.throws(() => license('fixture', 'LicenseRef-unreviewed'));
    assert.equal(license('fixture', 'MIT OR Apache-2.0'), 'MIT OR Apache-2.0');
    config();
    console.log('License and bundle configuration self-check passed');
  } else {
    console.log(JSON.stringify(audit(releaseTargets, args.includes('--offline')), null, 2));
  }
}
