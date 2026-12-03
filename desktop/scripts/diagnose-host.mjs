import { spawnSync } from 'node:child_process';
import { lstatSync, readFileSync, statfsSync } from 'node:fs';
import { createConnection, createServer } from 'node:net';
import { isAbsolute, join, resolve } from 'node:path';
import { verifyPersonalLock } from './verify-personal-lock.mjs';
import { networkAddress } from './privacy-rules.mjs';

const loopback = '127.0.0.1';
const WEBVIEW2 = '{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}';

function webview2() {
  if (process.platform !== 'win32') return { status: 'not_applicable' };
  const reg = join(process.env.SystemRoot ?? 'C:\\Windows', 'System32', 'reg.exe');
  for (const hive of ['HKLM', 'HKCU']) {
    const result = spawnSync(reg, [
      'query', hive + '\\SOFTWARE\\Microsoft\\EdgeUpdate\\Clients\\' + WEBVIEW2, '/v', 'pv', '/reg:32',
    ], { windowsHide: true, encoding: 'utf8', timeout: 5_000, maxBuffer: 64 * 1024 });
    const version = result.status === 0 && /\bpv\s+REG_SZ\s+([0-9]+(?:\.[0-9]+){3})\s*$/mi.exec(result.stdout)?.[1];
    if (version && version !== '0.0.0.0') return { status: 'installed', version };
  }
  return { status: 'not_detected' };
}

function lockPermissions() {
  try {
    const { checks } = verifyPersonalLock();
    return { status: 'compliant', checks };
  } catch {
    // Paths, SIDs and native error payloads belong to the local ACL check only.
    return { status: 'unavailable_or_noncompliant' };
  }
}

function connects(port) {
  return new Promise(resolveResult => {
    const socket = createConnection({ host: loopback, port });
    const finish = connected => {
      socket.destroy();
      resolveResult(connected);
    };
    socket.setTimeout(800);
    socket.once('connect', () => finish(true));
    socket.once('error', () => finish(false));
    socket.once('timeout', () => finish(false));
  });
}

async function verifyLoopback() {
  const server = createServer(socket => socket.destroy());
  try {
    await new Promise((ready, reject) => {
      server.once('error', reject);
      server.listen(0, loopback, ready);
    });
    const connected = await connects(server.address().port);
    return { status: connected ? 'reachable' : 'unreachable' };
  } catch {
    return { status: 'unreachable' };
  } finally {
    if (server.listening) await new Promise(done => server.close(done));
  }
}

async function checkProxy(port) {
  if (port === undefined) return { status: 'not_configured', message: 'Optional TCP proxy check is not configured.' };
  if (!/^[1-9][0-9]{0,4}$/.test(port) || Number(port) > 65535) return { status: 'invalid_port' };
  // A local TCP handshake verifies the listener without issuing a proxy request.
  return { status: await connects(Number(port)) ? 'reachable' : 'unreachable' };
}

function loadSettings(filename) {
  const base = process.env.BRIDGE_DESKTOP_STATE_DIR;
  if (!base || !isAbsolute(base)) return {};
  try {
    const file = join(base, filename);
    const stat = lstatSync(file);
    if (stat.isFile() && stat.size <= 16_384) return JSON.parse(readFileSync(file, 'utf8')) ?? {};
  } catch { /* No settings file is needed on a clean host. */ }
  return {};
}

const credentialQuery = new Set([
  'token', 'access_token', 'refresh_token', 'key', 'api_key', 'apikey',
  'password', 'secret', 'client_secret', 'authorization',
]);

function optionalUrl(value, name) {
  const agentd = name === 'agentd';
  const env = agentd ? 'BRIDGE_AGENTD_URL' : 'BRIDGE_BRAIN_URL';
  if (value === undefined) return {
    status: 'not_configured',
    message: agentd ? 'Optional local network service is not configured; local tools remain available.' :
      'Optional local model is not configured; offline rules are available.',
  };
  try {
    const authority = typeof value === 'string' && /^https?:\/\/([^/?#]+)/i.exec(value)?.[1];
    if (!authority || authority.includes('@') || value.length > 2048 || /[\s\p{Cc}\\]/u.test(value)) throw Error();
    const url = new URL(value);
    const scope = networkAddress(url.hostname);
    const local = url.hostname === 'localhost' || scope === 'loopback';
    const valid = agentd ? local && url.pathname === '/' && !/[?#]/.test(value) :
      (url.protocol === 'https:' || local || scope === 'lan') &&
      ![...url.searchParams.keys()].some(key => credentialQuery.has(key.toLowerCase()));
    if (url.username || url.password || url.port === '0' || !valid) throw Error();
    return { status: 'configured' };
  } catch {
    return { status: 'invalid_url', message: 'Check the desktop setting or ' + env + '.' };
  }
}

function diskSpace() {
  try {
    const { bavail, bsize } = statfsSync(resolve(process.env.CARGO_TARGET_DIR ?? '.'), { bigint: true });
    const freeMiB = Number((bavail * bsize) / 1048576n);
    return { status: freeMiB > 0 ? 'available' : 'full', free_mib: freeMiB };
  } catch {
    return { status: 'unavailable' };
  }
}

const [loopbackStatus, proxy] = await Promise.all([
  verifyLoopback(), checkProxy(process.env.BRIDGE_DIAG_PROXY_PORT),
]);
const desktopSettings = loadSettings('desktop-config.json');
const vesselSettings = loadSettings('vessel-config.json');
const brain = optionalUrl(vesselSettings.local_llm_url ?? desktopSettings.local_llm_url ?? process.env.BRIDGE_BRAIN_URL, 'brain');
const agentd = optionalUrl(desktopSettings.agentd_url ?? process.env.BRIDGE_AGENTD_URL, 'agentd');
const runtime = webview2();
const lock = lockPermissions();
const disk = diskSpace();
const passed = ['installed', 'not_applicable'].includes(runtime.status) &&
  lock.status === 'compliant' && loopbackStatus.status === 'reachable' &&
  ['reachable', 'not_configured'].includes(proxy.status) && disk.status === 'available' &&
  [brain, agentd].every(item => item.status !== 'invalid_url');
console.log(JSON.stringify({
  schema: 1, operation: 'diagnose-host', platform: process.platform, architecture: process.arch,
  passed, webview2: runtime, personal_lock: lock, loopback: loopbackStatus, proxy, brain, agentd, disk,
}));
process.exitCode = passed ? 0 : 1;
