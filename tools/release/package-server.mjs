import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { createReadStream } from 'node:fs';
import { chmod, copyFile, lstat, mkdir, mkdtemp, realpath, rename, rm, writeFile } from 'node:fs/promises';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { parseArgs } from 'node:util';

const repo = fileURLToPath(new URL('../../', import.meta.url));
const platforms = {
  'linux-x64': ['linux-x86_64', '', 'tar.gz'],
  'darwin-arm64': ['macos-aarch64', '', 'tar.gz'],
  'win32-x64': ['windows-x64', '.exe', 'zip'],
};

export function serverArchiveName(tag, platform = process.platform, arch = process.arch) {
  assert(/^v[0-9][A-Za-z0-9._-]*$/.test(tag), 'Expected a v-prefixed release tag safe for filenames');
  const target = platforms[`${platform}-${arch}`];
  assert(target, `Unsupported server release target: ${platform}-${arch}`);
  return `bridge-vessel-${tag}-${target[0]}.${target[2]}`;
}

async function stageFile(source, dest, mode) {
  const stat = await lstat(source);
  assert(stat.isFile() && await realpath(source) === source, `Expected a regular file: ${source}`);
  await mkdir(dirname(dest), { recursive: true });
  await copyFile(source, dest);
  await chmod(dest, mode);
}

export async function packageServer({ tag, binDir, outputDir, root = repo }) {
  const archiveName = serverArchiveName(tag);
  const [, suffix, format] = platforms[`${process.platform}-${process.arch}`];
  const folder = archiveName.slice(0, -(format.length + 1));
  const source = await realpath(root);
  const binaries = await realpath(binDir);
  const staticFiles = execFileSync('git', ['ls-files', '-z', '--', 'static/'], {
    cwd: source, encoding: 'utf8', windowsHide: true,
  }).split('\0').filter(Boolean);
  assert(staticFiles.includes('static/vessel.html'), 'Missing tracked Vessel web assets');

  const output = resolve(outputDir);
  await mkdir(output, { recursive: true });
  const temp = await mkdtemp(join(output, '.bridge-vessel-'));
  try {
    const app = join(temp, folder);
    for (const name of ['bridge', 'vessel-intel']) {
      const file = name + suffix;
      await stageFile(join(binaries, file), join(app, file), 0o755);
    }
    for (const file of staticFiles) {
      await stageFile(join(source, file), join(app, file), 0o644);
    }
    for (const file of ['LICENSE', 'THIRD_PARTY_NOTICES.md']) {
      await stageFile(join(source, file), join(app, file), 0o644);
    }
    await stageFile(join(source, 'tools/install-vessel.sh'), join(app, 'install-vessel.sh'), 0o755);
    await stageFile(join(source, 'tools/install-vessel.ps1'), join(app, 'install-vessel.ps1'), 0o644);

    const archive = join(temp, archiveName);
    const tar = process.platform === 'win32' && process.env.SystemRoot
      ? join(process.env.SystemRoot, 'System32', 'tar.exe') : 'tar';
    const flags = format === 'zip' ? ['--format', 'zip', '-cf'] : ['-czf'];
    execFileSync(tar, [...flags, archive, '-C', temp, folder], { windowsHide: true });

    const hash = createHash('sha256');
    for await (const chunk of createReadStream(archive)) hash.update(chunk);
    await writeFile(join(temp, 'SHA256SUMS'), `${hash.digest('hex')}  ${archiveName}\n`);
    await rename(archive, join(output, archiveName));
    await rename(join(temp, 'SHA256SUMS'), join(output, 'SHA256SUMS'));
    return join(output, archiveName);
  } finally {
    await rm(temp, { recursive: true, force: true });
  }
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const { values } = parseArgs({
    options: { tag: { type: 'string' }, 'bin-dir': { type: 'string' }, output: { type: 'string' } },
  });
  assert(values.tag && values['bin-dir'] && values.output,
    'Usage: node tools/release/package-server.mjs --tag TAG --bin-dir DIR --output DIR');
  console.log(await packageServer({ tag: values.tag, binDir: values['bin-dir'], outputDir: values.output }));
}
