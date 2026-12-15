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
  'next/assets/app-icons/cat.png': '26dfdbe7934a5c605ce098700cf39177835a9b4bd58da010d9744264ae83f0d4',
  'next/assets/app-icons/mark-dark.png': 'fcc127c0fbed7c394fed844811613c5ec59be1cc5b3a93044a90ddcecfc002ca',
  'next/assets/app-icons/mark-light.png': 'a82e07cdd7a6ba8211e42a0b3a7a6d16f654c8723fc2953bc075dcfe6518e460',
  'next/assets/app-icons/wordmark-dark.png': '19842e8ebea912ebc0feb0eafb470a3a4377b8b9a1a7ade93b1bd7ba6594dbcb',
  'next/assets/app-icons/wordmark-light.png': '42457b456dc6a8a6ca626a1fcd661eaac13831fd149560275e33ee825333743f',
  'next/assets/crush-tray.png': 'cb6119c40bfcb58e293639fc8ed555817c6a2bf2acfcd0a27f7740613147af11',
  'next/assets/crush.png': '72664f78ce7369734ccfe053b84389dffd0bd06b45b4cff8e7928a9b838f0b46',
  'next/assets/menubar/wordmark-dark.png': 'dd2a2f082362fa1a2af329c9544b1cdfb82b7d14e35f905e73835fb8065e1369',
  'next/assets/menubar/wordmark-light.png': 'fe2cbdd7cd7c76e3b9baad9f3e9cd68c24a9bb82b0c9f77a015e7a247bca4558',
  'next/plugins/net-kit/src/assets/icon.png': '8b39573f20a7e1f351d890acec41ecb2f125e093024fedeb3153727b75240d69',
  'next/assets/wallpapers/after-hours.png': '0d5436fe0246b977e0d0611cfa3f86c98ad7d5f133ecc5d838d1bd224e6e09f7',
  'next/assets/wallpapers/alpine.png': '247563a1b6ad1bb3d8fd092e95513136a0bcb68ebf5a7654249a08c4ebce7e1b',
  'next/assets/wallpapers/amber-crossing.png': '17d9873ff6d05ddc1c687f0b07f83782d1c8a0e3352d4043b15fbe0143e4d147',
  'next/assets/wallpapers/astronomer.png': 'cd6dca88b5fce42a5d5879446496f91d4156dad5028711ee9dd78130e2770d60',
  'next/assets/wallpapers/blue-orbit.png': '99fefc8e2c3ae42cdb54fa7f1980b411491e749189e3f3a455352e8d3c7d14b0',
  'next/assets/wallpapers/eclipse.png': '7b1f0fa5bb256c47ba7f43f9f8d65f8e55ab4dca1f7219da16d8e70483103bf9',
  'next/assets/wallpapers/green-river.png': 'ee0d86f07aef56ae741cd60a17d3b1c9eb3e8093994d0fea956a1b51ac390da7',
  'next/assets/wallpapers/hour-of-moss.png': '0bfdeb4e84e05348de8b455989f319020e2aa352cbe7034fb14e640ab9c2c3e6',
  'next/assets/wallpapers/islands.png': '1ae127ca7d1353261f8b8741d86f2348e4d5f83d3eb64daa5433ffd89764bdb0',
  'next/assets/wallpapers/lapis.png': '780ad00c8056265bf50a6e71629a11330fac5f88352597dd15474b889e5dafca',
  'next/assets/wallpapers/orchid.png': '0ee56ce986428e004b8e90ea6205ab5668408112d94c8e23060f5ea53309ed36',
  'next/assets/wallpapers/riviera.png': '5fac5d1fa1ba8defe850a4cd3f5bba85f788947da9aed1c15d85df146d7f28d6',
  'next/assets/wallpapers/salt-silk.png': 'e28cc359499d5d6fa72096b89099f5c0fb183983ee21ed540014b89343d96232',
  'next/assets/wallpapers/snow-pines.png': 'd60d450a069bca902189ea3c0f69f7fe240329abc5d02a338dbe1a7649d73846',
  'next/assets/wallpapers/tide-glass.png': '4c0fe1f1fcaa11fd4d1e29746b5bdfa9ae86a27d6b54a067d34efbf9427ff40a',
  'next/assets/wallpapers/wind-line.png': '9f106c4d63301eb7979c09ba8b028b298a51bde8a60b6ef31ac1dbd92b064ca7',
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
