import assert from 'node:assert/strict';
import { existsSync, lstatSync, readdirSync, readFileSync } from 'node:fs';
import { extname, join, relative, resolve, sep, win32 } from 'node:path';
import { fileURLToPath } from 'node:url';
import { audit, releaseTargets } from './license-sbom.mjs';
import { releaseError, releaseStep, reportFailure } from './release-diagnostics.mjs';
import { addressRules, auditText, literalUrls } from './privacy-rules.mjs';

export const desktop = fileURLToPath(new URL('../', import.meta.url));
const json = (file) => JSON.parse(readFileSync(join(desktop, file), 'utf8'));
const csp = "default-src 'none'; script-src 'self'; style-src 'self' 'unsafe-inline'; font-src 'self'; img-src 'self' data:; connect-src 'self' ipc: http://ipc.localhost";

function filesAt(directory) {
  return readdirSync(directory, { withFileTypes: true }).flatMap((entry) => {
    const path = join(directory, entry.name);
    if (entry.isDirectory()) return filesAt(path);
    assert(entry.isFile(), `Unexpected linked or special resource ${relative(desktop, path)}`);
    return [path];
  });
}

function checkedUrls(file, text) {
  const allowed = {
    // These exact loopback literals are used by the runner and the compiled test fixtures.
    'src-tauri/src/bin/cell-runner.rs': [
      'http://127.0.0.1:PORT', 'http://127.0.0.1:{port}/fixture/egress',
    ],
    'src-tauri/src/vessel_client.rs': [
      '//127.0.0.1:49153/status', 'http://127.0.0.1:49152/', 'http://fixture@127.0.0.1:49152/status',
    ],
    'src-tauri/src/brain.rs': [],
    'src-tauri/src/discover.rs': ['https://github.com/stablyai/orca/releases'],
    'src-tauri/src/egress.rs': ['https://api.ip.sb/geoip'],
  }[file] ?? [];
  const urls = [...new Set(literalUrls(text))].sort();
  assert(urls.length === allowed.length && urls.every((url, i) => url === allowed[i]),
    'Review URL literals in ' + file);
  return urls;
}

export function auditDesktopSource(file, text) {
  const [finding] = auditText('desktop/' + file, text, line => addressRules(line, true));
  assert(!finding, finding && finding.rule + ' in ' + file + ':' + finding.line);
  if (!/^(?:index\.html|src\/|src-tauri\/src\/)/.test(file) ||
      !/\.(rs|ts|css|html)$/.test(file) || /(?:\/tests\.rs|\.test\.ts)$/.test(file)) return [];
  const production = ['src-tauri/src/loopback.rs', 'src-tauri/src/net.rs'].includes(file) ?
    text.split('#[cfg(test)]')[0] : text;
  return checkedUrls(file, production);
}

export function desktopSources() {
  const files = ['index.html', 'package.json', 'package-lock.json', 'cage-release.json',
    'src-tauri/build.rs', 'src-tauri/Cargo.toml', 'src-tauri/Cargo.lock',
    ...readdirSync(join(desktop, 'src-tauri')).filter(file => /^tauri.*\.json5?$/.test(file))
      .map(file => 'src-tauri/' + file)].map(file => join(desktop, file));
  for (const directory of ['src', 'scripts', 'src-tauri/src', 'src-tauri/tests', 'src-tauri/capabilities']) {
    files.push(...filesAt(join(desktop, directory)));
  }
  return files.filter(file => /\.(?:rs|ts|js|css|html|mjs|py|sh|ps1|json5?|toml|lock)$/.test(file));
}

function releaseSecurity() {
  const tauri = json('src-tauri/tauri.conf.json');
  assert.deepEqual(tauri.app.security, { csp });
  assert.equal(tauri.$schema, 'https://schema.tauri.app/config/2');
  assert(tauri.app.windows.every((window) => !('url' in window)), 'A WebView cannot load a remote app');
  const capabilities = join(desktop, 'src-tauri/capabilities');
  assert.deepEqual(readdirSync(capabilities), ['main.json']);
  const { $schema, description, ...access } = json('src-tauri/capabilities/main.json');
  assert.deepEqual(access, { identifier: 'main', windows: ['main'], permissions: ['core:event:allow-listen', 'core:event:allow-unlisten'] });
  const cage = json('cage-release.json');
  assert(/^\d+\.\d+\.\d+$/.test(cage.version));
  assert.equal(cage.release, `https://github.com/Lee-xeo/Claude-Cage/releases/tag/v${cage.version}`);
  assert.deepEqual(Object.keys(cage.assets).sort(), ['darwin-arm64', 'darwin-x64', 'linux-x64', 'win32-x64']);
  for (const { name, bytes, sha256 } of Object.values(cage.assets)) {
    assert(name.startsWith(`Cage-${cage.version}-`) && Number.isSafeInteger(bytes) && bytes > 0 && /^[0-9a-f]{64}$/.test(sha256));
  }
  assert(!existsSync(join(desktop, 'src-tauri/resources')), 'Review resources before bundling');
  const endpoints = {};
  for (const source of desktopSources()) {
    const file = relative(desktop, source).split(sep).join('/');
    const urls = auditDesktopSource(file, readFileSync(source, 'utf8'));
    if (urls.length || file === 'src-tauri/src/brain.rs') endpoints[file] = urls;
  }
  return { csp, endpoints, cage_release: cage.release, capabilities: access };
}

// Tauri 会把带盘符的 frontendDist 解析成 URL，导致换机器后找不到首页。
export function windowsFrontendPath(tauri, dist) {
  const path = win32.relative(tauri, dist);
  assert(path && !win32.isAbsolute(path) && !path.includes(':'),
    'Keep the Windows project and CARGO_TARGET_DIR on the same drive to embed the frontend');
  return path.replaceAll('\\', '/');
}

export function distributionFiles(dist = join(desktop, 'dist')) {
  if (!existsSync(dist)) return null;
  assert(lstatSync(dist).isDirectory(), 'dist must be a real directory');
  const assets = filesAt(dist).map((file) => relative(dist, file).split(sep).join('/')).sort();
  assert(assets.includes('index.html'), 'dist is missing index.html');
  for (const file of assets) {
    assert(!/cage.*(?:install|setup)|\.app(?:\/|$)/i.test(file), 'Cage installer in frontend resources');
    assert(file === 'index.html' || /^assets\/[a-zA-Z\d_.-]+$/.test(file) &&
      ['.js', '.css', '.png', '.svg', '.ico', '.woff2'].includes(extname(file)), `Unexpected bundled frontend resource ${file}`);
  }
  return assets;
}

function versions(sbom) {
  const pkg = json('package.json');
  const lock = json('package-lock.json');
  const root = lock.packages[''];
  const project = { name: pkg.name, version: pkg.version };
  assert(/^\d+\.\d+\.\d+$/.test(project.version));
  assert.equal(lock.lockfileVersion, 3);
  for (const source of [lock, root, sbom.project]) assert.deepEqual({ name: source.name, version: source.version }, project);
  assert.equal(json('src-tauri/tauri.conf.json').version, project.version);
  for (const key of ['dependencies', 'devDependencies']) {
    assert.deepEqual(root[key], pkg[key]);
    for (const [name, pin] of Object.entries(pkg[key])) assert.equal(lock.packages[`node_modules/${name}`]?.version, pin, name);
  }
  const tauri = pkg.dependencies['@tauri-apps/api'];
  assert.equal(pkg.devDependencies['@tauri-apps/cli'], tauri);
  for (const packages of Object.values(sbom.cargo)) assert.equal(packages.find(({ name }) => name === 'tauri')?.version, tauri);
  return { ...project, tauri };
}

export function preflight(offline = false) {
  const security = releaseStep('Release security', 'Review the rejected endpoint, resource or bundle policy.', releaseSecurity);
  const distribution = releaseStep('Frontend distribution', 'Rebuild desktop/dist from the audited frontend.', distributionFiles);
  const sbom = releaseStep(
    'Locked dependency audit',
    offline ? 'Populate the locked Cargo cache for every listed target before running offline.' :
      'Check Cargo, the pinned lockfiles and the dependency license report.',
    () => audit(releaseTargets, offline),
  );
  const app = releaseStep('Release versions', 'Use matching versions and pins in the existing manifests.', () => versions(sbom));
  return {
    schema: 1, passed: true, app, security, distribution, sbom,
    evidence: { offline, targets: [...releaseTargets], npm_packages: sbom.npm.length, lockfiles: sbom.locks },
  };
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  try {
    const args = process.argv.slice(2);
    if (args.length > 1 || args.length === 1 && args[0] !== '--offline') {
      throw releaseError('Preflight arguments', 'Unrecognized or repeated argument',
        'Run node scripts/release-preflight.mjs [--offline].');
    }
    console.log(JSON.stringify(preflight(args.length === 1), null, 2));
  } catch (error) {
    reportFailure('preflight', error);
  }
}
