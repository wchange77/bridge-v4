import { createHash } from 'node:crypto';
import { readFileSync } from 'node:fs';
import { isIP } from 'node:net';

let allowances;
const loadAllowances = () => allowances ??= JSON.parse(readFileSync(new URL('./privacy-allowlist.json', import.meta.url), 'utf8'));

export function networkAddress(input) {
  const address = input.replace(/^\[|\]$/g, '').split('%', 1)[0];
  switch (isIP(address)) {
    case 4: {
      const [a, b] = address.split('.').map(Number);
      if (a === 127) return 'loopback';
      if (a === 10 || a === 172 && b >= 16 && b <= 31 || a === 192 && b === 168 ||
          a === 100 && b >= 64 && b <= 127) return 'lan';
      if (a === 169 && b === 254) return 'link-local';
      return null;
    }
    case 6: {
      const host = new URL('http://' + '[' + address + ']').hostname.slice(1, -1);
      if (host === ['', '', '1'].join(':')) return 'loopback';
      if (host.startsWith('::ffff:')) {
        return networkAddress(host.split(':').slice(-2).flatMap(word => {
          const n = Number.parseInt(word, 16);
          return [n >> 8, n & 255];
        }).join('.'));
      }
      if (/^f[cd][\da-f]{2}:/.test(host)) return 'ula';
      if (/^fe[89ab][\da-f]:/.test(host)) return 'link-local';
      return null;
    }
    default: return null;
  }
}

export function literalUrls(text) {
  return [...text.matchAll(/\b(?:https?|wss?):\/\/(?:[\p{L}\p{N}_%@]|(?=\[[\da-f:]))[^\s"'\x60<>)\\;]*|["'\x60(=](\/\/(?:[\p{L}\p{N}_%@]|(?=\[[\da-f:]))[^\s"'\x60<>)\\;]*)/giu)]
    .map(([value, relativeUrl]) => relativeUrl ?? value);
}

export function addressRules(line, includeLoopback = false) {
  const rules = new Set();
  const add = address => {
    const kind = networkAddress(address);
    if (kind === 'loopback' && includeLoopback) rules.add('loopback-ip');
    else if (kind && kind !== 'loopback') rules.add('private-ip');
  };
  // 地址后紧跟句末句点、或作 nip.io 这类主机名前缀时也要认出来；五段及以上的点分数字（版本号）仍然不算。
  for (const match of line.matchAll(/(?<!\d|\d\.)(?:\d{1,3}\.){3}\d{1,3}(?!\.?\d)/g)) add(match[0]);
  for (const match of line.matchAll(/(?<![\w:])(?:[\da-f]{0,4}:){2,7}(?:(?:\d{1,3}\.){3}\d{1,3}|[\da-f]{0,4})(?![\w:])/gi)) add(match[0]);
  for (const raw of literalUrls(line)) {
    try {
      add(new URL(raw.startsWith('//') ? 'https:' + raw : raw).hostname);
    } catch { /* A format string can contain a dynamic host or port. */ }
  }
  return rules;
}

export function findingKey(file, line, rule) {
  return createHash('sha256').update(file + '\0' + rule + '\0' + line.trim()).digest('hex');
}

export function auditText(file, text, detect, used = new Map(), approved = loadAllowances()) {
  const findings = [];
  const lines = text.split(/\r?\n/);
  for (const [index, line] of lines.entries()) {
    for (const rule of detect(line)) {
      const key = findingKey(file, line, rule);
      const hits = used.get(key) ?? 0;
      if (hits < (approved[rule]?.[key] ?? 0)) used.set(key, hits + 1);
      else findings.push({ file, line: index + 1, rule });
    }
  }
  return findings;
}
