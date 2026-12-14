import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import {
  closeSync, constants, copyFileSync, createReadStream, existsSync, lstatSync, mkdirSync,
  mkdtempSync, openSync, readdirSync, readFileSync, readSync, writeFileSync,
} from 'node:fs';
import { tmpdir } from 'node:os';
import { basename, extname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { desktop, distributionFiles, preflight } from './release-preflight.mjs';
import { releaseError, releaseStep, reportFailure } from './release-diagnostics.mjs';
import { targets } from './license-sbom.mjs';

const installers = /^Bridge[_ -](\d+\.\d+\.\d+)[_ -][a-z\d][a-z\d_. -]*\.(?:deb|dmg|msi|exe)$/i;
const sides = { linux: ['deb'], darwin: ['dmg'], win32: ['msi', 'nsis'] };
const suffixes = { linux: ['.deb'], darwin: ['.dmg'], win32: ['.exe', '.msi'] };

async function sha256(file) {
  const checksum = createHash('sha256');
  for await (const chunk of createReadStream(file)) checksum.update(chunk);
  return checksum.digest('hex');
}

function appleDouble(path) {
  const info = lstatSync(path);
  if (!info.isFile() || info.size < 26) return false;
  const fd = openSync(path, 'r');
  try {
    const header = Buffer.alloc(8);
    return readSync(fd, header, 0, header.length, 0) === header.length &&
      header.readUInt32BE(0) === 0x00051607 && header.readUInt32BE(4) === 0x00020000;
  } finally {
    closeSync(fd);
  }
}

export async function verifyArtifacts(out) {
  assert(lstatSync(out).isDirectory(), 'Installer directory must be a real directory');
  const manifest = join(out, 'SHA256SUMS');
  assert(existsSync(manifest), 'SHA256SUMS is missing');
  const meta = lstatSync(manifest);
  assert(meta.isFile() && meta.size > 0 && meta.size <= 16384, 'Invalid SHA256SUMS');
  const content = readFileSync(manifest);
  const entries = new Map();
  const versions = new Set();
  for (const line of content.toString('utf8').trimEnd().split(/\r?\n/)) {
    const pair = /^([0-9a-f]{64})  (.+)$/.exec(line);
    const match = pair && installers.exec(pair[2]);
    assert(match && !entries.has(pair[2]), 'Invalid or repeated entry in SHA256SUMS');
    entries.set(pair[2], pair[1]);
    versions.add(match[1]);
  }
  assert(versions.size === 1, 'Installers in one release must have the same version');
  const reports = new Set(['SHA256SUMS', 'release-preflight.json', 'release-evidence.json']);
  const actual = [];
  for (const name of readdirSync(out)) {
    const path = join(out, name);
    if (reports.has(name)) {
      assert(lstatSync(path).isFile(), 'Release report must be a regular file');
    } else if (name === 'acceptance.json') {
      // Optional; the desktop helper validates this separately.
    } else if (name.startsWith('._') &&
      (entries.has(name.slice(2)) || reports.has(name.slice(2)) || name === '._acceptance.json') &&
      appleDouble(path)) {
      // macOS on SMB writes AppleDouble data beside known release files.
    } else if (/\.(deb|dmg|msi|exe|appimage|pkg|rpm)$/i.test(name)) {
      actual.push(name);
    } else {
      throw new Error('Unexpected file in release directory');
    }
  }
  actual.sort();
  assert.deepEqual(actual, [...entries.keys()].sort(), 'Release directory and SHA256SUMS disagree');
  const extensions = actual.map(name => extname(name).toLowerCase()).sort();
  const platform = Object.keys(suffixes).find(key => suffixes[key].join(',') === extensions.join(','));
  assert(platform, 'Expected one .deb, one .dmg, or both one .msi and one .exe');

  const artifacts = [];
  for (const [name, expected] of entries) {
    const artifact = join(out, name);
    const info = lstatSync(artifact);
    assert(info.isFile() && info.size > 0, 'Invalid installer ' + name);
    assert.equal(await sha256(artifact), expected, 'SHA-256 mismatch for ' + name);
    artifacts.push({ name, bytes: info.size, sha256: expected });
  }
  return {
    schema: 1, passed: true, platform, version: [...versions][0],
    directory: out, manifest_sha256: createHash('sha256').update(content).digest('hex'),
    artifacts,
  };
}

const windowsMsiQuery = String.raw`
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)
$installer = New-Object -ComObject WindowsInstaller.Installer
# OpenDatabase mode 0 is read-only. No installer actions run.
$db = $installer.OpenDatabase($env:BRIDGE_MSI_TABLE_PATH, 0)
function Read-Column([string]$sql) {
  $view = $db.OpenView($sql)
  try {
    [void]$view.Execute()
    while ($record = $view.Fetch()) { $record.StringData(1) }
  } finally { [void]$view.Close() }
}
[PSCustomObject]@{
  product = Read-Column "SELECT Value FROM Property WHERE Property = 'ProductName'"
  version = Read-Column "SELECT Value FROM Property WHERE Property = 'ProductVersion'"
  files = @(Read-Column "SELECT FileName FROM File")
  binaries = @(Read-Column "SELECT Name FROM Binary")
  cabinets = @(Read-Column "SELECT Cabinet FROM Media")
  streams = @(Read-Column "SELECT Name FROM _Streams")
} | ConvertTo-Json -Compress -Depth 4
`;

const msiBinaries = [
  'WixUIWixca', 'WixUI_Bmp_Banner', 'WixUI_Bmp_Dialog', 'WixUI_Bmp_New',
  'WixUI_Bmp_Up', 'WixUI_Ico_Exclam', 'WixUI_Ico_Info',
];
const msiStreams = ['\u0005SummaryInformation', 'app.cab', 'Icon.ProductIcon', ...msiBinaries.map(name => 'Binary.' + name)];

export function validateMsiTables(tables, expectedVersion) {
  const sameSet = (actual, expected) => Array.isArray(actual) &&
    [...actual].sort().join('\0') === [...expected].sort().join('\0');
  assert.equal(tables.product, 'Bridge', 'MSI ProductName differs from the release name');
  assert.equal(tables.version, expectedVersion, 'MSI ProductVersion differs from SHA256SUMS');
  const payload = ['bridge-v4-desktop.exe', 'cell-runner.exe'];
  assert(Array.isArray(tables.files) &&
    sameSet(tables.files.map(file => file.split('|').at(-1)), payload), 'MSI contains unexpected payload files');
  assert(sameSet(tables.binaries, msiBinaries), 'MSI contains unexpected Binary rows');
  assert(sameSet(tables.cabinets, ['#app.cab']), 'MSI needs its single embedded cabinet');
  assert(sameSet(tables.streams, msiStreams), 'MSI contains unexpected streams');
  return { product_name: tables.product, product_version: tables.version, payload, cabinet: 'embedded', extra_streams: 0 };
}

function inspectWindowsMsi(path, version) {
  const system = join(process.env.SystemRoot ?? 'C:\\Windows', 'System32');
  const powershell = join(system, 'WindowsPowerShell', 'v1.0', 'powershell.exe');
  const result = spawnSync(powershell, [
    '-NoProfile', '-NonInteractive', '-EncodedCommand', Buffer.from(windowsMsiQuery, 'utf16le').toString('base64'),
  ], {
    encoding: 'utf8', windowsHide: true, timeout: 20_000, maxBuffer: 64 * 1024,
    env: { ...process.env, BRIDGE_MSI_TABLE_PATH: path },
  });
  assert.equal(result.status, 0, 'Windows Installer could not read the MSI tables');
  return validateMsiTables(JSON.parse(result.stdout), version);
}

async function verify(out) {
  const report = await verifyArtifacts(out);
  if (process.platform === 'win32' && report.platform === 'win32') {
    const msi = report.artifacts.find(artifact => extname(artifact.name).toLowerCase() === '.msi');
    report.msi = inspectWindowsMsi(join(out, msi.name), report.version);
  }
  return { ...report, acceptance: verifyAcceptance(out, report.manifest_sha256) };
}

function verifyAcceptance(out, digest) {
  if (existsSync(join(out, 'acceptance.json'))) {
    const target = resolve(desktop, process.env.CARGO_TARGET_DIR ?? 'src-tauri/target');
    const name = process.platform === 'win32' ? 'bridge-release-acceptance.exe' : 'bridge-release-acceptance';
    const result = spawnSync(join(target, 'release', 'examples', name), [out, digest], {
      encoding: 'utf8', windowsHide: true, timeout: 2_000, maxBuffer: 1024,
    });
    const status = result.stdout?.trim();
    if (result.status === 0 && (status === 'current' || status === 'stale')) return { status };
  }
  return { status: 'unavailable', message: '验收状态不可用' };
}

function buildCommit() {
  try {
    const options = { timeout: 3_000 };
    if (run('git', ['status', '--porcelain'], options)) return undefined;
    const sha = run('git', ['rev-parse', '--verify', 'HEAD^{commit}'], options).trim();
    return /^(?:[a-f0-9]{40}|[a-f0-9]{64})$/.test(sha) ? sha : undefined;
  } catch {
    return undefined;
  }
}

function run(program, args, options = {}) {
  const result = spawnSync(program, args, {
    cwd: desktop, encoding: 'utf8', windowsHide: true, maxBuffer: 16 * 1024 * 1024, ...options,
  });
  if (result.error) throw result.error;
  if (result.status !== 0) {
    const output = [result.stderr, result.stdout].filter(Boolean).join('\n');
    const detail = output.replace(/\x1b\[[0-9;]*[A-Za-z]/g, '').split(/\r?\n/)
      .map(line => line.trim())
      .find(line => /(?:^|\s)(?:error(?:\[[\w-]+\])?:|fatal:|error\s+\S)/i.test(line));
    throw new Error(program + ' exited with ' + (result.status ?? result.signal ?? 'unknown status') +
      (detail ? '\n' + (detail.startsWith('error') ? detail : 'Error: ' + detail) : ''));
  }
  return result.stdout;
}

function snapshot(root, version) {
  const found = new Map();
  for (const type of sides[process.platform]) {
    const directory = join(root, 'release', 'bundle', type);
    if (!existsSync(directory)) continue;
    assert(lstatSync(directory).isDirectory(), 'Invalid bundle directory ' + directory);
    for (const name of readdirSync(directory)) {
      if (!suffixes[process.platform].includes(extname(name).toLowerCase())) continue;
      assert(!/cage/i.test(name), 'Cage installer in bundle directory: ' + name);
      if (!installers.test(name) || !name.toLowerCase().startsWith('bridge_' + version + '_')) continue;
      const path = join(directory, name);
      const meta = lstatSync(path);
      assert(meta.isFile() && meta.size > 0, 'Invalid generated installer ' + name);
      found.set(path, [meta.dev, meta.ino, meta.size, meta.mtimeMs, meta.ctimeMs].join('/'));
    }
  }
  return found;
}

function checkWindowsOfflineTools(target) {
  const cache = join(target, '.tauri');
  // Match the verified cache inputs used by the pinned Tauri CLI 2.13 packaging toolset.
  const wix = [
    'candle.exe', 'candle.exe.config', 'darice.cub', 'light.exe', 'light.exe.config',
    'wconsole.dll', 'winterop.dll', 'wix.dll', 'WixUIExtension.dll', 'WixUtilExtension.dll',
  ].map(name => join('WixTools-3.14.1', name));
  for (const relative of [...wix, join('NSIS-3.13', 'makensis.exe')]) {
    const tool = join(cache, relative);
    assert(existsSync(tool) && lstatSync(tool).isFile(), 'Missing offline tool ' + tool);
  }
  const pinned = [
    [join('NSIS-3.13', 'NSIS.exe'), 'sha1', '6d45d4e8ccf18fe1fdac9164058f356102a2ecf2'],
    ...Object.entries({
      'x86-unicode': 'fc918620b9b0cf5166bf2d341e961c60a10b27161f668225e6bff41e5371a8b9',
      'x86-ansi': 'f4987cf181a1b52dcdce0fc0ce5e1674bee9b6d10bda9bfd69e136b36d517014',
      'amd64-unicode': '5dc24f5ceb783d7e90bfbe62548cfbb059b1cb9ad7618cbdbfa28fa5d3b992d6',
    }).map(([arch, digest]) => [
      join('NSIS-plugins', 'nsis_tauri_utils-0.6.1', 'Plugins', arch, 'nsis_tauri_utils.dll'),
      'sha256', digest,
    ]),
  ];
  for (const [relative, algorithm, expected] of pinned) {
    const tool = join(cache, relative);
    assert(existsSync(tool) && lstatSync(tool).isFile(), 'Missing offline tool ' + tool);
    const actual = createHash(algorithm).update(readFileSync(tool)).digest('hex');
    assert.equal(actual, expected, 'Offline tool checksum mismatch for ' + tool);
  }
}

async function build(out, offline) {
  const host = targets[process.platform]?.[process.arch];
  if (!host) throw releaseError('Native host', 'Unsupported platform or architecture', 'Build on a supported Linux, macOS or Windows host.');
  const compiler = releaseStep('Rust toolchain', 'Put the native Rust toolchain ' + host + ' on PATH.', () => {
    const version = run('rustc', ['-vV'], { timeout: 15_000 });
    assert(version.split(/\r?\n/).includes('host: ' + host), 'Rust host differs from ' + host);
    return version.split(/\r?\n/)[0];
  });
  if (process.platform === 'linux') {
    releaseStep('Linux native libraries', 'Install pkg-config, GTK 3 and WebKitGTK 4.1 development libraries.', () => {
      run('pkg-config', ['--print-errors', '--exists', 'gtk+-3.0', 'webkit2gtk-4.1'], { timeout: 15_000 });
    });
  }
  releaseStep('Tauri CLI', 'Install the locked desktop packages with npm ci before packaging.', () => {
    assert(existsSync(join(desktop, 'node_modules/@tauri-apps/cli/tauri.js')), 'Tauri CLI is missing');
  });
  releaseStep('Output directory', 'Choose a new or empty output directory on the build drive.', () => {
    if (!existsSync(out)) mkdirSync(out, { recursive: true });
    assert(lstatSync(out).isDirectory() && readdirSync(out).length === 0, 'Installer output directory is not empty or is linked');
  });
  const report = preflight(offline);
  const commit = buildCommit();
  const target = resolve(desktop, process.env.CARGO_TARGET_DIR ?? 'src-tauri/target');
  if (offline && process.platform === 'win32') {
    releaseStep('Windows offline tools', 'Seed CARGO_TARGET_DIR/.tauri with the pinned WiX and NSIS cache.', () => checkWindowsOfflineTools(target));
  }
  const old = releaseStep('Bundle directory', 'Use a dedicated native CARGO_TARGET_DIR.', () => snapshot(target, report.app.version));
  const frontend = join(target, 'bridge-frontend-dist');
  const env = { ...process.env, CARGO_TARGET_DIR: target, BRIDGE_RELEASE_FRONTEND_DIR: frontend };
  delete env.CARGO_BUILD_TARGET;
  if (process.platform === 'win32') env.BRIDGE_RELEASE_LOCAL_TOOLS = '1';
  if (offline) {
    env.CARGO_NET_OFFLINE = 'true';
    env.npm_config_offline = 'true';
  }
  releaseStep('Native Tauri packaging',
    offline ? 'Check the offline tool cache, MSVC/SDK or native build prerequisites and the first compiler error.' :
      'Check the native SDK and the first compiler or bundler error.',
    () => run(process.execPath, ['scripts/package.mjs'], { env }));
  try {
    run('cargo', ['build', '--manifest-path', 'src-tauri/Cargo.toml', '--locked',
      '--release', '--features', 'native-ui', '--example', 'bridge-release-acceptance'],
    { env, timeout: 120_000 });
  } catch {
    // The release verifier still works without its optional acceptance helper.
  }
  for (const [file, expected] of [['src-tauri/Cargo.lock', report.sbom.locks.cargo_sha256], ['package-lock.json', report.sbom.locks.npm_sha256]]) {
    if (await sha256(join(desktop, file)) !== expected) {
      throw releaseError('Lockfile integrity', file + ' changed during packaging', 'Build from the pinned project without updating dependencies.');
    }
  }

  report.distribution = releaseStep('Frontend distribution', 'Check the audited Vite build in the target directory.', () => {
    const distribution = distributionFiles(frontend);
    assert(distribution, 'Missing Tauri frontend distribution');
    return distribution;
  });
  const fresh = releaseStep('Native bundle outputs', 'Check that Tauri built every installer for the current host.', () => {
    const files = [...snapshot(target, report.app.version)]
      .filter(([path, stamp]) => old.get(path) !== stamp).map(([path]) => path).sort();
    const actual = files.map(path => extname(path).toLowerCase()).sort();
    assert.deepEqual(actual, suffixes[process.platform], 'Missing or repeated native installer type: ' + actual.join(', '));
    return files;
  });
  const lines = [];
  try {
    for (const source of fresh) {
      const name = basename(source);
      copyFileSync(source, join(out, name), constants.COPYFILE_EXCL);
      lines.push((await sha256(source)) + '  ' + name);
    }
    writeFileSync(join(out, 'release-preflight.json'), JSON.stringify(report, null, 2) + '\n', { flag: 'wx' });
    writeFileSync(join(out, 'SHA256SUMS'), lines.join('\n') + '\n', { flag: 'wx' });
    const checked = {
      ...await verify(out), operation: 'build', offline, host, compiler,
      build_commit: commit && buildCommit() === commit ? commit : undefined,
      lockfiles: report.sbom.locks, checks: ['preflight', 'native-bundle', 'sha256',
        ...(process.platform === 'win32' ? ['msi-tables'] : [])],
    };
    writeFileSync(join(out, 'release-evidence.json'), JSON.stringify(checked, null, 2) + '\n', { flag: 'wx' });
    return checked;
  } catch (error) {
    throw releaseError('Installer export', error, 'Check disk space and retry with a new, empty output directory.');
  }
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const args = process.argv.slice(2);
  const operation = args[0] === '--verify' ? 'verify' : 'build';
  try {
    if (operation === 'verify') {
      if (args.length !== 2 || args[1].startsWith('--')) {
        throw releaseError('Verify arguments', 'Expected one release directory', 'Use --verify DIR.');
      }
      let result;
      try {
        result = await verify(resolve(args[1]));
      } catch (error) {
        throw releaseError('Installer verification', error, 'Use the complete release directory and its original SHA256SUMS.');
      }
      console.log(JSON.stringify({ ...result, operation }));
    } else {
      const offline = args.includes('--offline');
      const flags = args.filter((arg) => arg !== '--offline');
      if (args.length - flags.length > 1 ||
          flags.length && (flags.length !== 2 || flags[0] !== '--output' || flags[1].startsWith('--'))) {
        throw releaseError('Build arguments', 'Unrecognized or repeated argument', 'Use [--offline] [--output DIR] or --verify DIR.');
      }
      const out = releaseStep('Output directory', 'Set TMPDIR or --output to a writable data-drive directory.', () =>
        flags.length ? resolve(flags[1]) : mkdtempSync(join(tmpdir(), 'bridge-native-release-')));
      console.log(JSON.stringify(await build(out, offline)));
    }
  } catch (error) {
    reportFailure(operation, error);
  }
}
