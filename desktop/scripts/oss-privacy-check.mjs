import { execFileSync, spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { lstatSync, readFileSync, realpathSync } from 'node:fs';
import { extname, isAbsolute, relative, resolve, sep } from 'node:path';
import { fileURLToPath } from 'node:url';
import { addressRules, auditText, literalUrls, networkAddress } from './privacy-rules.mjs';

const secretPatterns = [
  /-----BEGIN (?:[A-Z0-9]+ )*PRIVATE KEY(?: BLOCK)?-----/,
  /\bbearer[ \t]+[a-z0-9._~+/=-]{16,}/i,
  /\bbasic[ \t]+[a-z0-9+/=]{16,}/i,
  /\bauthorization[ \t]*:[ \t]*["']?(?:bearer|basic|token|apikey|api-key|oauth|negotiate)[ \t]+[a-z0-9._~+/=-]{12,}/i,
  /\bauthorization[ \t]*:[ \t]*["']?(?:digest|aws4-hmac-sha256)[ \t]+[^\r\n]*\b(?:response|nonce|cnonce|credential|signature|opaque)[ \t]*=[ \t]*["']?[a-z0-9._~+/=-]{12,}/i,
  /(?:^|[^a-zA-Z0-9_])(?:sk[-_]|gh[pousr]_|github_pat_|glpat-|bvl_|bm_|brf_|xox[baprs]-|AIza|ya29\.|npm_|pypi-|hf_|rk_live_|sq0atp-)[a-zA-Z0-9._-]{16,}/,
  /\bSG\.[A-Za-z0-9_-]{16,}\.[A-Za-z0-9_-]{16,}\b/,
  /\beyJ[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{10,}\b/,
  /\b(?:AKIA|ASIA)[A-Z0-9]{16}\b/,
  /:\/\/[^\s/@:[\]{}]{2,}:[^\s/@[\]{}]{4,}@/,
];
const cookieHeader = /\b(?:set-cookie|cookie)[ \t]*:/gi;
const cookieAttr = /^(?:path|domain|expires|max-age|samesite|priority)$/i;
const quotedSecretPrefix = /(?:^|[^a-z0-9_-])[a-z0-9_-]*(?:api[_-]?key|access[_-]?token|refresh[_-]?token|client[_-]?secret|secret[_-]?key|private[_-]?key|aws_secret_access_key|token|password|passwd)["']?[ \t]*[:=][ \t]*(["'])/gi;
const templatePlaceholder = /^(?:\$\{[a-zA-Z0-9_.:-]+\}|\{[a-zA-Z0-9_.:-]+\}|\{\{[a-zA-Z0-9_.:-]+\}\})$/;
const unquotedSecretKv = /(?:^|[^a-z0-9_-])[a-z0-9_-]*(?:api[_-]?key|access[_-]?token|refresh[_-]?token|client[_-]?secret|secret[_-]?key|private[_-]?key|aws_secret_access_key|token|password|passwd)[ \t]*[:=][ \t]*([a-z0-9._~+/=-]{12,})(?=[ \t]*(?:$|[,;#]))/gi;
const codeIdentifier = /^[a-zA-Z_]+(?:_[a-zA-Z]+|\.[a-zA-Z_]+)+$/;
function hasCookieSecret(text) {
  for (const match of text.matchAll(cookieHeader)) {
    const rest = text.slice(match.index + match[0].length);
    const lineEnd = rest.search(/[\r\n]/);
    const line = lineEnd < 0 ? rest : rest.slice(0, lineEnd);
    for (const part of line.split(';')) {
      const eq = part.indexOf('=');
      if (eq <= 0) continue;
      const name = part.slice(0, eq).trim().replace(/^["']+/, '');
      if (!/^[a-z0-9_.-]+$/i.test(name) || cookieAttr.test(name)) continue;
      let val = part.slice(eq + 1).trim();
      if ((val.startsWith('"') && val.endsWith('"')) || (val.startsWith("'") && val.endsWith("'"))) {
        val = val.slice(1, -1);
      } else if (val.endsWith('"') || val.endsWith("'")) {
        val = val.slice(0, -1);
      }
      if (val.length >= 12 && /^[\x21-\x7e]+$/.test(val) && !templatePlaceholder.test(val)) return true;
    }
  }
  return false;
}
function hasQuotedSecretKv(text) {
  for (const match of text.matchAll(quotedSecretPrefix)) {
    const quote = match[1];
    let i = match.index + match[0].length;
    let val = '';
    let closed = false;
    while (i < text.length) {
      const ch = text[i];
      if (ch === '\r' || ch === '\n') break;
      if (ch === '\\' && i + 1 < text.length && text[i + 1] !== '\r' && text[i + 1] !== '\n') {
        val += text[i + 1];
        i += 2;
        continue;
      }
      if (ch === quote) {
        closed = true;
        break;
      }
      val += ch;
      i += 1;
    }
    const trimmed = val.trim();
    if (closed && trimmed.length >= 12 && /^[\x20-\x7e]+$/.test(val) && !templatePlaceholder.test(trimmed)) {
      return true;
    }
  }
  return false;
}
function hasSecret(text) {
  if (secretPatterns.some(pattern => pattern.test(text))) return true;
  if (hasCookieSecret(text) || hasQuotedSecretKv(text)) return true;
  for (const match of text.matchAll(unquotedSecretKv)) {
    if (!codeIdentifier.test(match[1])) return true;
  }
  return false;
}
const unsafePath = /(?:\/(?:home|Users|Volumes|srv|mnt\/[a-z]|private\/var\/folders)\/[\w.-]+|~\/[\w.-]+|(?:^|[^\w])(?:[a-z]:[\\/]{1,2}(?!(?:Windows|Program Files(?: \(x86\))?)(?:[\\/"'\s]|$))[\w.$-]+|(?:\\{2}|\\{4})[\w.-]+\\{1,2}[\w.$-]+))/i;
const sensitiveFile = /(?:^|\/)(?:\.env(?:\.(?!(?:example|sample|template)$)[^/]+)?|\.(?:aws|ssh|gnupg|codex|claude|gemini|netrc|npmrc|pypirc)|oauth_creds\.json|credentials\.(?:json|ini|toml)|cookies?\.(?:json|txt|sqlite)|id_(?:rsa|dsa|ed25519|ecdsa)|[^/]+\.(?:key|pem|pfx|p12))(?:$|\/)/i;
const cageInstaller = /(?:^|\/)cage[-_][^/]+\.(?:appimage|deb|dmg|exe|msi|pkg|rpm|zip)$/i;
const maxFileBytes = 4 * 1024 * 1024;
const approvedBinaryMagic = {
  '.png': b => b.length >= 8 && b[0] === 0x89 && b[1] === 0x50 && b[2] === 0x4e && b[3] === 0x47 &&
    b[4] === 0x0d && b[5] === 0x0a && b[6] === 0x1a && b[7] === 0x0a,
  '.ico': b => b.length >= 4 && b[0] === 0x00 && b[1] === 0x00 && (b[2] === 0x01 || b[2] === 0x02) && b[3] === 0x00,
  '.icns': b => b.length >= 4 && b.toString('ascii', 0, 4) === 'icns',
  '.jpg': b => b.length >= 3 && b[0] === 0xff && b[1] === 0xd8 && b[2] === 0xff,
  '.jpeg': b => b.length >= 3 && b[0] === 0xff && b[1] === 0xd8 && b[2] === 0xff,
  '.gif': b => b.length >= 6 && (b.toString('ascii', 0, 6) === 'GIF87a' || b.toString('ascii', 0, 6) === 'GIF89a'),
  '.webp': b => b.length >= 12 && b.toString('ascii', 0, 4) === 'RIFF' && b.toString('ascii', 8, 12) === 'WEBP',
  '.woff2': b => b.length >= 4 && b.toString('ascii', 0, 4) === 'wOF2',
  '.woff': b => b.length >= 4 && b.toString('ascii', 0, 4) === 'wOFF',
  '.ttf': b => b.length >= 4 && (
    (b[0] === 0x00 && b[1] === 0x01 && b[2] === 0x00 && b[3] === 0x00) || b.toString('ascii', 0, 4) === 'true'
  ),
  '.otf': b => b.length >= 4 && b.toString('ascii', 0, 4) === 'OTTO',
};

export const approvedBinaries = Object.freeze({
  'docs/assets/hero-banner.jpg': 'b3841d047dbbff1357f2550a6bebacf7b431a7160f1725a3c964e927a0896120',
  'desktop/src-tauri/icons/icon.icns': '7833707606db6d2c8c9e533be9fad16b76a955b3428304721414691665a05499',
  'desktop/src-tauri/icons/icon.ico': 'e645356604b69d140181967b1dd3bc2fdf0ebf162c81bc2e03c0d22a3d402ec9',
  'desktop/src-tauri/icons/icon.png': '56edbc695f11a784ceea15a9039846ac4780f106c0777ce17e888475a6bb3f06',
  'static/icon.ico': '0ae8ca29955d45e718193d3b4afd1bbaa117a55fa1534085d00ac76d1d1553b9',
});

function isApprovedBinary(rel, content, approved = approvedBinaries) {
  const check = approvedBinaryMagic[extname(rel).toLowerCase()];
  if (!check || !check(content) || !Object.hasOwn(approved, rel)) return false;
  const digest = createHash('sha256').update(content).digest('hex');
  return approved[rel] === digest;
}

function isAsciiTextByte(byte) {
  return byte === 0x09 || byte === 0x0a || byte === 0x0d || (byte >= 0x20 && byte <= 0x7e);
}

function tryDecodeUtf16(bytes, encoding) {
  if (bytes.length % 2 !== 0) return null;
  try {
    const text = new TextDecoder(encoding, { fatal: true }).decode(bytes);
    return text.includes('\0') ? null : text;
  } catch {
    return null;
  }
}

export function decodeAuditableText(content) {
  if (!content.includes(0)) {
    try {
      return { kind: 'utf8', texts: [new TextDecoder('utf-8', { fatal: true }).decode(content)] };
    } catch {
      return { kind: 'binary', texts: [new TextDecoder('utf-8', { fatal: false }).decode(content)] };
    }
  }
  if (content.length >= 2) {
    if (content[0] === 0xff && content[1] === 0xfe &&
        !(content.length >= 4 && content[2] === 0x00 && content[3] === 0x00)) {
      const text = tryDecodeUtf16(content.subarray(2), 'utf-16le');
      if (text !== null) return { kind: 'utf16', texts: [text] };
    }
    if (content[0] === 0xfe && content[1] === 0xff) {
      const text = tryDecodeUtf16(content.subarray(2), 'utf-16be');
      if (text !== null) return { kind: 'utf16', texts: [text] };
    }
  }
  if (content.length >= 4 && content.length % 2 === 0) {
    const pairs = content.length / 2;
    let evenNul = 0, oddNul = 0, evenAscii = 0, oddAscii = 0;
    for (let i = 0; i < content.length; i += 2) {
      const a = content[i], b = content[i + 1];
      if (a === 0) evenNul += 1;
      else if (isAsciiTextByte(a)) evenAscii += 1;
      if (b === 0) oddNul += 1;
      else if (isAsciiTextByte(b)) oddAscii += 1;
    }
    if (oddNul > evenNul && oddNul >= Math.max(2, Math.floor(pairs * 0.25)) && evenAscii >= Math.floor(oddNul * 0.8)) {
      const text = tryDecodeUtf16(content, 'utf-16le');
      if (text !== null) return { kind: 'utf16', texts: [text] };
    }
    if (evenNul > oddNul && evenNul >= Math.max(2, Math.floor(pairs * 0.25)) && oddAscii >= Math.floor(evenNul * 0.8)) {
      const text = tryDecodeUtf16(content, 'utf-16be');
      if (text !== null) return { kind: 'utf16', texts: [text] };
    }
  }
  const raw = new TextDecoder('utf-8', { fatal: false }).decode(content);
  const splitNul = raw.replaceAll('\0', '\n');
  const stripNul = raw.replaceAll('\0', '');
  const texts = splitNul === stripNul ? [splitNul] : [splitNul, stripNul];
  return { kind: 'nul-binary', texts };
}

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
  if (hasSecret(line)) rules.add('credential');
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

function pushUniqueFinding(findings, seen, entry) {
  const key = `${entry.file}\0${entry.line ?? ''}\0${entry.rule}`;
  if (!seen.has(key)) {
    seen.add(key);
    findings.push(entry);
  }
}

function checkFilename(rel, findings, seen) {
  if (/[\p{Cc}]/u.test(rel) || hasSecret(rel) || unsafePath.test(rel) || sensitiveFile.test(rel)) {
    pushUniqueFinding(findings, seen, { file: '<withheld>', rule: 'sensitive-file' });
    return false;
  }
  if (cageInstaller.test(rel)) {
    pushUniqueFinding(findings, seen, { file: rel, rule: 'cage-installer' });
    return false;
  }
  return true;
}

function auditContent(rel, content, used, findings, seen, approved) {
  if (content.length > maxFileBytes) {
    pushUniqueFinding(findings, seen, { file: rel, rule: 'unscannable-file' });
    return false;
  }
  if (isApprovedBinary(rel, content, approved)) return false;
  const binaryExt = Object.hasOwn(approvedBinaryMagic, extname(rel).toLowerCase());
  const decoded = decodeAuditableText(content);
  if (decoded.kind === 'utf8' || decoded.kind === 'utf16') {
    const reported = new Set();
    for (const item of auditText(rel, decoded.texts[0], privacyRules, used)) {
      reported.add(item.rule);
      pushUniqueFinding(findings, seen, item);
    }
    if (decoded.kind === 'utf16') {
      const rawView = new TextDecoder('utf-8', { fatal: false }).decode(content).replaceAll('\0', '\n');
      for (const item of auditText(rel, rawView, privacyRules, used)) {
        if (!reported.has(item.rule)) {
          reported.add(item.rule);
          pushUniqueFinding(findings, seen, item);
        }
      }
    }
    if (binaryExt) pushUniqueFinding(findings, seen, { file: rel, rule: 'unapproved-binary' });
    return true;
  }
  const perFileRules = new Set();
  for (const view of decoded.texts) {
    for (const item of auditText(rel, view, privacyRules, used)) {
      if (!perFileRules.has(item.rule)) {
        perFileRules.add(item.rule);
        pushUniqueFinding(findings, seen, item);
      }
    }
  }
  pushUniqueFinding(findings, seen, { file: rel, rule: 'unapproved-binary' });
  return true;
}

function readGitBlobs(gitBuf, root, oids) {
  const unique = [...new Set(oids)];
  const blobs = new Map();
  if (!unique.length) return blobs;
  const checkOut = gitBuf(['cat-file', '--batch-check'], root, Buffer.from(unique.join('\n') + '\n')).toString('utf8');
  const lines = checkOut.split('\n');
  if (lines.at(-1) === '') lines.pop();
  if (lines.length !== unique.length) throw Error('git cat-file batch-check mismatch');
  const valid = [];
  for (let i = 0; i < unique.length; i += 1) {
    const parts = lines[i].split(' ');
    if (parts.length !== 3 || parts[0] !== unique[i] || parts[1] !== 'blob') {
      blobs.set(unique[i], null);
      continue;
    }
    const size = Number(parts[2]);
    if (!Number.isSafeInteger(size) || size < 0 || size > maxFileBytes) {
      blobs.set(unique[i], null);
      continue;
    }
    valid.push({ oid: unique[i], size });
  }
  const chunks = [];
  let chunk = [];
  let chunkBytes = 0;
  for (const item of valid) {
    if (chunk.length && (chunk.length >= 256 || chunkBytes + item.size > maxFileBytes)) {
      chunks.push(chunk);
      chunk = [];
      chunkBytes = 0;
    }
    chunk.push(item.oid);
    chunkBytes += item.size;
  }
  if (chunk.length) chunks.push(chunk);
  for (const batch of chunks) {
    const raw = gitBuf(['cat-file', '--batch'], root, Buffer.from(batch.join('\n') + '\n'));
    let offset = 0;
    for (const expectedOid of batch) {
      const nl = raw.indexOf(0x0a, offset);
      if (nl < 0) throw Error('truncated git cat-file header');
      const parts = raw.subarray(offset, nl).toString('utf8').split(' ');
      const size = Number(parts[2]);
      if (parts.length !== 3 || parts[0] !== expectedOid || parts[1] !== 'blob' ||
          !Number.isSafeInteger(size) || size < 0 || size > maxFileBytes) {
        throw Error('invalid git cat-file frame');
      }
      const start = nl + 1;
      const end = start + size;
      if (end >= raw.length || raw[end] !== 0x0a) throw Error('truncated git cat-file body');
      blobs.set(expectedOid, raw.subarray(start, end));
      offset = end + 1;
    }
    if (offset !== raw.length) throw Error('trailing git cat-file bytes');
  }
  return blobs;
}

function listTreeEntries(git, root, rev) {
  if (typeof rev !== 'string' || !rev || rev.startsWith('-') || /[\p{Cc}]/u.test(rev)) {
    throw Error('invalid git revision');
  }
  const tree = git(['rev-parse', '--verify', '-q', `${rev}^{tree}`], root).trim();
  if (!/^[0-9a-f]{40,64}$/.test(tree)) throw Error('invalid tree oid');
  const out = git(['ls-tree', '-r', '-z', tree], root);
  const entries = [];
  for (const rec of out.split('\0')) {
    if (!rec) continue;
    const match = /^([0-7]{6}) (blob|tree|commit) ([0-9a-f]{40,64})\t([\s\S]+)$/.exec(rec);
    if (!match) throw Error('invalid ls-tree entry');
    entries.push({ mode: match[1], type: match[2], oid: match[3], rel: match[4].replaceAll('\\', '/') });
  }
  return entries;
}

function listIndexEntries(git, root) {
  const out = git(['ls-files', '--stage', '-z'], root);
  const entries = [];
  for (const rec of out.split('\0')) {
    if (!rec) continue;
    const match = /^([0-7]{6}) ([0-9a-f]{40,64}) [0-3]\t([\s\S]+)$/.exec(rec);
    if (!match) throw Error('invalid ls-files stage entry');
    entries.push({
      mode: match[1],
      type: match[1] === '160000' ? 'commit' : 'blob',
      oid: match[2],
      rel: match[3].replaceAll('\\', '/'),
    });
  }
  return entries;
}

function mergeApproved(target, snapshot) {
  for (const [key, count] of snapshot.entries()) {
    target.set(key, Math.max(target.get(key) ?? 0, count));
  }
}

export function scanRepository(cwd, options = {}) {
  const approved = options.approvedBinaries ?? approvedBinaries;
  const gitEnv = { ...process.env, GIT_NO_REPLACE_OBJECTS: '1' };
  const gitBuf = (args, directory = cwd, input = undefined) => execFileSync(
    'git',
    ['--no-replace-objects', '-c', 'core.quotepath=false', ...args],
    {
      cwd: directory, env: gitEnv, windowsHide: true,
      stdio: [input === undefined ? 'ignore' : 'pipe', 'pipe', 'ignore'],
      input, maxBuffer: 24 * 1024 * 1024, timeout: 20_000,
    },
  );
  const gitRun = (args, directory = cwd) => spawnSync(
    'git',
    ['--no-replace-objects', '-c', 'core.quotepath=false', ...args],
    {
      cwd: directory, env: gitEnv, encoding: 'utf8', windowsHide: true,
      stdio: ['ignore', 'pipe', 'pipe'], timeout: 20_000,
    },
  );
  const git = (args, directory = cwd) => gitBuf(args, directory).toString('utf8');
  const root = realpathSync(git(['rev-parse', '--show-toplevel']).trimEnd());
  let scanned = 0;
  const findings = [];
  const seen = new Set();
  const approvedUsed = new Map();

  const hasHeadCommit = () => {
    const rev = gitRun(['rev-parse', '--verify', '--quiet', 'HEAD^{commit}'], root);
    if (rev.error) throw rev.error;
    if (rev.status === 0 && /^[0-9a-f]{40,64}\r?\n?$/.test(rev.stdout)) return true;
    if (rev.status !== 1 || rev.stdout !== '' || rev.stderr !== '') {
      throw Error('unable to resolve HEAD');
    }
    const sym = gitRun(['symbolic-ref', '--quiet', 'HEAD'], root);
    if (sym.error || sym.status !== 0) throw Error('invalid HEAD');
    const ref = sym.stdout.trim();
    if (!ref.startsWith('refs/heads/')) throw Error('invalid HEAD symbolic ref');
    const show = gitRun(['show-ref', '--verify', '--quiet', ref], root);
    if (show.error || show.status !== 1 || show.stdout !== '' || show.stderr !== '') {
      throw Error('corrupt HEAD reference');
    }
    return false;
  };

  const auditGitEntries = (entries) => {
    const used = new Map();
    const toFetch = [];
    for (const entry of entries) {
      if (!checkFilename(entry.rel, findings, seen)) continue;
      if (entry.mode === '120000' || entry.type !== 'blob') {
        pushUniqueFinding(findings, seen, { file: entry.rel, rule: 'unscannable-file' });
        continue;
      }
      toFetch.push(entry);
    }
    const blobs = readGitBlobs(gitBuf, root, toFetch.map(e => e.oid));
    for (const entry of toFetch) {
      const content = blobs.get(entry.oid);
      if (!content) {
        pushUniqueFinding(findings, seen, { file: entry.rel, rule: 'unscannable-file' });
        continue;
      }
      if (auditContent(entry.rel, content, used, findings, seen, approved)) scanned += 1;
    }
    mergeApproved(approvedUsed, used);
  };

  if (options.rev) {
    auditGitEntries(listTreeEntries(git, root, options.rev));
  } else if (options.staged) {
    auditGitEntries(listIndexEntries(git, root));
  } else {
    const headEntries = hasHeadCommit() ? listTreeEntries(git, root, 'HEAD') : [];
    if (headEntries.length) auditGitEntries(headEntries);
    const headKeys = new Map(headEntries.map(e => [e.rel, `${e.mode}:${e.oid}`]));
    const indexEntries = listIndexEntries(git, root);
    const distinctIndex = indexEntries.filter(e => headKeys.get(e.rel) !== `${e.mode}:${e.oid}`);
    if (distinctIndex.length) auditGitEntries(distinctIndex);

    const worktreeFiles = new Set(
      git(['ls-files', '-z', '--modified', '--others', '--exclude-standard'], root).split('\0').filter(Boolean),
    );
    const worktreeUsed = new Map();
    for (const file of worktreeFiles) {
      const rel = file.replaceAll('\\', '/');
      if (!checkFilename(rel, findings, seen)) continue;
      try {
        const path = resolve(root, file);
        const inside = relative(root, path);
        if (!inside || inside === '..' || inside.startsWith('..' + sep) || isAbsolute(inside)) throw Error();
        const stat = lstatSync(path);
        if (!stat.isFile() || stat.nlink !== 1 || stat.size > maxFileBytes || realpathSync(path) !== path) throw Error();
        const content = readFileSync(path);
        if (auditContent(rel, content, worktreeUsed, findings, seen, approved)) scanned += 1;
      } catch (error) {
        if (error.code !== 'ENOENT') pushUniqueFinding(findings, seen, { file: rel, rule: 'unscannable-file' });
      }
    }
    mergeApproved(approvedUsed, worktreeUsed);
  }
  return {
    schema: 1, operation: 'oss-privacy-check', passed: findings.length === 0,
    scanned_files: scanned, approved_findings: [...approvedUsed.values()].reduce((a, b) => a + b, 0), findings,
  };
}

function parseCliArgs(args) {
  if (args.length === 0) return {};
  if (args.length === 1 && (args[0] === '--staged' || args[0] === '--index')) return { staged: true };
  if (args.length === 2 && (args[0] === '--rev' || args[0] === '--tree') && args[1] && !args[1].startsWith('-')) {
    return { rev: args[1] };
  }
  return null;
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const options = parseCliArgs(process.argv.slice(2));
  let report;
  if (!options) {
    report = { schema: 1, operation: 'oss-privacy-check', passed: false, findings: [{ rule: 'invalid-arguments' }] };
  } else {
    try {
      report = scanRepository(process.cwd(), options);
    } catch {
      report = { schema: 1, operation: 'oss-privacy-check', passed: false, findings: [{ rule: 'repository-unavailable' }] };
    }
  }
  console.log(JSON.stringify(report));
  process.exitCode = report.passed ? 0 : 1;
}
