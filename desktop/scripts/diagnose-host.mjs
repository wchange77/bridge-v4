import { spawnSync } from 'node:child_process';
import { statfsSync } from 'node:fs';
import { createConnection, createServer } from 'node:net';
import { join, resolve } from 'node:path';
import { verifyPersonalLock } from './verify-personal-lock.mjs';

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
  if (port === undefined) return { status: 'not_configured' };
  if (!/^[1-9][0-9]{0,4}$/.test(port) || Number(port) > 65535) return { status: 'invalid_port' };
  // A local TCP handshake verifies the listener without issuing a proxy request.
  return { status: await connects(Number(port)) ? 'reachable' : 'unreachable' };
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
const runtime = webview2();
const lock = lockPermissions();
const disk = diskSpace();
const passed = ['installed', 'not_applicable'].includes(runtime.status) &&
  lock.status === 'compliant' && loopbackStatus.status === 'reachable' &&
  ['reachable', 'not_configured'].includes(proxy.status) && disk.status === 'available';
console.log(JSON.stringify({
  schema: 1, operation: 'diagnose-host', platform: process.platform, architecture: process.arch,
  passed, webview2: runtime, personal_lock: lock, loopback: loopbackStatus, proxy, disk,
}));
process.exitCode = passed ? 0 : 1;
