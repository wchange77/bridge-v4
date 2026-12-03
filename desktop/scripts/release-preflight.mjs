import assert from 'node:assert/strict';
import { existsSync, lstatSync, readdirSync, readFileSync } from 'node:fs';
import { extname, join, relative, resolve, sep } from 'node:path';
import { fileURLToPath } from 'node:url';
import { audit, releaseTargets } from './license-sbom.mjs';
import { releaseError, releaseStep, reportFailure } from './release-diagnostics.mjs';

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

function literalUrls(text) {
  return [...text.matchAll(/\b(?:https?|wss?):\/\/[\w\d][^\s"'`<>)\\;]*|["'`(=](\/\/[\w\d][^\s"'`<>)\\;]*)/g)]
    .map(([value, relativeUrl]) => relativeUrl ?? value);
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
    'src-tauri/src/brain.rs': ['http://127.0.0.1:8009/v1/systemone'],
    'src-tauri/src/egress.rs': ['https://api.ip.sb/geoip'],
    'src-tauri/src/net.rs': ['http://127.0.0.1:8791'],
  }[file] ?? [];
  const urls = [...new Set(literalUrls(text))].sort();
  assert.deepEqual(urls, allowed, `Review URL literals in ${file}`);
  return urls;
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
  const sources = [join(desktop, 'index.html'), ...filesAt(join(desktop, 'src')), ...filesAt(join(desktop, 'src-tauri/src'))];
  const endpoints = {};
  for (const source of sources) {
    if (!/\.(rs|ts|css|html)$/.test(source) || /(?:[\\/]tests\.rs|\.test\.ts)$/.test(source)) continue;
    const file = relative(desktop, source).split(sep).join('/');
    const text = readFileSync(source, 'utf8');
    const production = file === 'src-tauri/src/loopback.rs' || file === 'src-tauri/src/net.rs' ? text.split('#[cfg(test)]')[0] : text;
    const urls = checkedUrls(file, production);
    if (urls.length) endpoints[file] = urls;
  }
  return { csp, endpoints, cage_release: cage.release, capabilities: access };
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
