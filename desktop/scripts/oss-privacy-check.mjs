import { execFileSync } from 'node:child_process';
import { lstatSync, readFileSync, realpathSync } from 'node:fs';
import { isAbsolute, relative, resolve, sep } from 'node:path';
import { fileURLToPath } from 'node:url';
import { addressRules, auditText, literalUrls, networkAddress } from './privacy-rules.mjs';

const secret = /-----BEGIN (?:[A-Z]+ )?PRIVATE KEY-----|\b(?:(?:gh[pousr]_|github_pat_|glpat-|xox[baprs]-|sk[-_]|bvl_|bm_|brf_|hf_|npm_|pypi-|ya29\.)[\w-]{16,}|(?:AKIA|ASIA)[A-Z0-9]{16}|AIza[\w-]{35}|eyJ[\w-]{8,}\.[\w-]{8,}\.[\w-]{12,})\b/;
const unsafePath = /(?:\/(?:home|Users|Volumes|srv|mnt\/[a-z]|private\/var\/folders)\/[\w.-]+|~\/[\w.-]+|(?:^|[^\w])(?:[a-z]:[\\/]{1,2}(?!(?:Windows|Program Files(?: \(x86\))?)(?:[\\/"'\s]|$))[\w.$-]+|(?:\\{2}|\\{4})[\w.-]+\\{1,2}[\w.$-]+))/i;
const sensitiveFile = /(?:^|\/)(?:\.env(?:\.(?!(?:example|sample|template)$)[^/]+)?|\.(?:aws|ssh|gnupg|codex|claude|gemini|netrc|npmrc|pypirc)|oauth_creds\.json|credentials\.(?:json|ini|toml)|cookies?\.(?:json|txt|sqlite)|id_(?:rsa|dsa|ed25519|ecdsa)|[^/]+\.(?:key|pem|pfx|p12))(?:$|\/)/i;
const cageInstaller = /(?:^|\/)cage[-_][^/]+\.(?:appimage|deb|dmg|exe|msi|pkg|rpm|zip)$/i;
const maxFileBytes = 4 * 1024 * 1024;

function isDocIpv4(host) {
  const m = /^(\d+)\.(\d+)\.(\d+)\.(\d+)$/.exec(host);
  if (!m) return false;
  const [a, b, c] = [Number(m[1]), Number(m[2]), Number(m[3])];
  return (a === 192 && b === 0 && c === 2) || (a === 198 && b === 51 && c === 100) || (a === 203 && b === 0 && c === 113);
}

function declaredLink(url) {
  const host = url.hostname.toLowerCase();
  if (host === 'localhost' || host.endsWith('.localhost') || networkAddress(host) || isDocIpv4(host)) return true;
  if (host === 'example' || /\.(?:example|invalid|test)$/.test(host) ||
      /(?:^|\.)example\.(?:com|net|org)$/.test(host)) return true;
  if (url.protocol !== 'https:' || url.port) return false;
  return host === 'registry.npmjs.org' && /^\/(?:@[\w.-]+\/)?[\w.-]+\/-\/[\w.-]+\.tgz$/.test(url.pathname) ||
    host === 'github.com' && (/^\/rust-lang\/crates\.io-index\/?$/.test(url.pathname) ||
      /^\/Lee-xeo\/Claude-Cage\/releases(?:\/tag\/v\d+\.\d+\.\d+)?\/?$/.test(url.pathname) ||
      /^\/stablyai\/orca\/releases\/?$/.test(url.pathname) ||
      /^\/wchange77\/bridge-v4(?:\/.*)?$/.test(url.pathname)) ||
    host === 'api-docs.deepseek.com' ||
    host === 'schema.tauri.app' && /^\/(?:config|capability)\/2$/.test(url.pathname) ||
    host === 'api.ip.sb' && url.pathname === '/geoip';
}

export function privacyRules(line) {
  const rules = addressRules(line);
  if (secret.test(line)) rules.add('credential');
  if (unsafePath.test(line)) rules.add('host-path');
  for (const raw of literalUrls(line)) {
    const absolute = raw.startsWith('//') ? 'https:' + raw : raw;
    const authority = absolute.split('://')[1]?.split(/[/?#]/, 1)[0];
    if (authority?.includes('@')) rules.add('credential');
    try {
      const url = new URL(absolute.replace(/[.,]+$/, ''));
      if (url.username || url.password || [...url.searchParams.keys()].some(key =>
        /^(?:token|access_token|refresh_token|api_?key|password|client_secret)$/i.test(key))) rules.add('credential');
      if (!declaredLink(url)) rules.add('external-link');
    } catch {
      // A literal host still counts when source text interpolates the port.
      const host = authority?.match(/^(\[[^\]]+\]|[^:]+)/)?.[1];
      if (host && host !== 'localhost' && networkAddress(host) !== 'loopback') rules.add('external-link');
    }
  }
  return rules;
}

export function scanRepository(cwd) {
  const git = (args, directory = cwd) => execFileSync('git', args, {
    cwd: directory, encoding: 'utf8', windowsHide: true, stdio: ['ignore', 'pipe', 'ignore'],
    maxBuffer: 8 * 1024 * 1024, timeout: 20_000,
  });
  const root = realpathSync(git(['rev-parse', '--show-toplevel']).trimEnd());
  const files = new Set(git(['ls-files', '-z', '--cached', '--others', '--exclude-standard'], root)
    .split('\0').filter(Boolean));
  let scanned = 0;
  const findings = [];
  const used = new Map();
  for (const file of files) {
    const rel = file.replaceAll('\\', '/');
    if (/[\p{Cc}]/u.test(rel) || secret.test(rel) || unsafePath.test(rel) || sensitiveFile.test(rel)) {
      findings.push({ file: '<withheld>', rule: 'sensitive-file' });
      continue;
    }
    if (cageInstaller.test(rel)) {
      findings.push({ file: rel, rule: 'cage-installer' });
      continue;
    }
    try {
      const path = resolve(root, file);
      const inside = relative(root, path);
      if (!inside || inside === '..' || inside.startsWith('..' + sep) || isAbsolute(inside)) throw Error();
      const stat = lstatSync(path);
      if (!stat.isFile() || stat.nlink !== 1 || stat.size > maxFileBytes || realpathSync(path) !== path) throw Error();
      const content = readFileSync(path);
      // shortcut: binary content is not searched for literals; native packaging audits artifact payloads.
      if (content.includes(0)) continue;
      findings.push(...auditText(rel, new TextDecoder('utf-8', { fatal: true }).decode(content), privacyRules, used));
      scanned += 1;
    } catch (error) {
      if (error.code !== 'ENOENT') findings.push({ file: rel, rule: 'unscannable-file' });
    }
  }
  return {
    schema: 1, operation: 'oss-privacy-check', passed: findings.length === 0,
    scanned_files: scanned, approved_findings: [...used.values()].reduce((a, b) => a + b, 0), findings,
  };
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  let report;
  try {
    report = scanRepository(process.cwd());
  } catch {
    report = { schema: 1, operation: 'oss-privacy-check', passed: false, findings: [{ rule: 'repository-unavailable' }] };
  }
  console.log(JSON.stringify(report));
  process.exitCode = report.passed ? 0 : 1;
}
