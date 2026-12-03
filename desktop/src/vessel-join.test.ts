import test from 'node:test';
import assert from 'node:assert/strict';
import { canUseNativeDiffModel, JOIN_CONFIG_LIMIT, parseLocalModelUrl, parseVesselJoinConfig, VESSEL_PROJECT_LIMIT } from './panel-logic.ts';

const format = 'bridge-vessel-join-v1';
const draft = { format, endpoint: 'https://vessel.example.test', projects: [{ project_id: 'demo', repo: 'docs-team/demo' }] };
const parse = (fields: Record<string, unknown> = {}) => parseVesselJoinConfig(JSON.stringify({ ...draft, ...fields }));

test('imports public connection fields and normalizes origins and the Ed25519 key', () => {
  assert.deepEqual(parse({
    endpoint: ' HTTPS://VESSEL.EXAMPLE.TEST:443/ ', intel_endpoint: 'https://intel.example.test:8843/',
    clean_signing_key: 'A1'.repeat(32), local_llm_url: ' http://brain.local:8009/v1/systemone ',
    projects: [...draft.projects, { project_id: ' next ', repo: 'next' }],
  }), {
    endpoint: 'https://vessel.example.test', intel_endpoint: 'https://intel.example.test:8843',
    clean_signing_key: 'a1'.repeat(32), local_llm_url: 'http://brain.local:8009/v1/systemone',
    projects: [...draft.projects, { project_id: 'next', repo: 'next' }],
  });
  assert.equal(parse({ endpoint: 'http://127.0.0.1:8791/' }).endpoint, 'http://127.0.0.1:8791');
  assert.equal(parse({ endpoint: 'http://[::1]:8791' }).endpoint, 'http://[::1]:8791');
});

test('omitted, null and blank optional values fall back locally', () => {
  for (const optional of [{}, { intel_endpoint: null, clean_signing_key: null, local_llm_url: null },
    { intel_endpoint: '  ', clean_signing_key: '', local_llm_url: '  ' }]) {
    assert.deepEqual(parse({ ...optional, projects: [] }), {
      endpoint: draft.endpoint, intel_endpoint: null, clean_signing_key: null, local_llm_url: null, projects: [],
    });
  }
});

test('reports malformed JSON, wrong shapes and missing required fields in Chinese', () => {
  for (const text of ['{', ' ', '{"format":}']) assert.throws(() => parseVesselJoinConfig(text), /有效的 JSON/);
  for (const text of ['null', '[]', '123', '"hello"']) assert.throws(() => parseVesselJoinConfig(text), /JSON 对象/);
  for (const value of [undefined, null, 'v1']) assert.throws(() => parse({ format: value }), /format/);
  for (const value of [undefined, null, '  ']) assert.throws(() => parse({ endpoint: value }), /缺少舰艇地址/);
  assert.throws(() => parse({ endpoint: 123 }), /填写文本/);
  assert.throws(() => parse({ intel_endpoint: {} }), /Intel 地址/);
  for (const value of [null, undefined, 'demo', { project_id: 'demo' }]) assert.throws(() => parse({ projects: value }), /JSON 数组/);
  assert.throws(() => parse({ clean_signing_key: 'a1' }), /Ed25519/);
  assert.throws(() => parse({ clean_signing_key: 123 }), /清理签名公钥/);
  assert.throws(() => parseVesselJoinConfig(' '.repeat(JOIN_CONFIG_LIMIT + 1)), /过长/);
});

test('rejects invalid or credential-bearing Vessel and Intel origins', () => {
  for (const endpoint of [
    'javascript:alert(1)', 'file:///path', 'http://vessel.lan', 'http://localhost', '//vessel.lan',
    'https:///vessel.example.test', 'https://vessel.example.test/pod', 'https://vessel.lan?', 'https://vessel.lan#',
    'https://user:password@vessel.lan', 'https://@vessel.lan', 'https://not a host', 'https://vessel.lan\\bad',
    'https://[broken', 'https://vessel.lan:65536', 'https://%41%',
  ]) assert.throws(() => parse({ endpoint }), /HTTPS 源地址/, endpoint);
  assert.throws(() => parse({ intel_endpoint: 'ws://intel.lan:443' }), /Intel 地址/);
});

test('rejects mixed-in tokens, private keys, local paths and unexpected keys without reflecting them', () => {
  const token = 'bvl_' + 'A'.repeat(43);
  for (const [fields, message] of [
    [{ token }, /疑似个人令牌/],
    [{ endpoint: 'https://' + token + '.lan' }, /疑似个人令牌/],
    [{ projects: [{ project_id: 'demo', repo: 'demo', member_token: '' }] }, /移除令牌/],
    [{ projects: [{ project_id: 'demo', repo: 'demo', path: '/fixture/home/project' }] }, /本机路径/],
    [{ ['__proto__']: { polluted: true } }, /未知字段/],
    [{ personal_token: null }, /未知字段/],
    [{ clean_signing_key: '-----BEGIN OPENSSH PRIVATE KEY-----' }, /私钥/],
  ] as const) assert.throws(() => parse(fields), (error: Error) => message.test(error.message) && !error.message.includes(token));
  const canonical = JSON.stringify({ ...draft, endpoint: 'https://' + token + '.lan' });
  assert.throws(() => parseVesselJoinConfig(canonical.slice(0, -1) + ',"endpoint":"https://vessel.lan"}'), /疑似个人令牌/);
  assert.throws(() => parseVesselJoinConfig(canonical.replace(token, '\\u0062' + token.slice(1))), /疑似个人令牌/);
  assert.equal(Object.hasOwn(Object.prototype, 'polluted'), false);
});

test('validates public project mappings and enforces the native project count limit', () => {
  const projects = Array.from({ length: VESSEL_PROJECT_LIMIT }, (_, index) => ({ project_id: 'proj-' + index, repo: 'demo' }));
  assert.equal(parse({ projects }).projects.length, VESSEL_PROJECT_LIMIT);
  assert.throws(() => parse({ projects: [...projects, { project_id: 'extra', repo: 'demo' }] }), /最多登记/);
  assert.throws(() => parse({ projects: [draft.projects[0], { project_id: 'demo', repo: 'other' }] }), /重复/);
  for (const project_id of [null, '', '../escape', 'demo..other', 'private-demo', 'a'.repeat(81)]) {
    assert.throws(() => parse({ projects: [{ project_id, repo: 'demo' }] }), /有效的公开项目/);
  }
  assert.throws(() => parse({ projects: [null] }), /项目条目须为 JSON 对象/);
  assert.throws(() => parse({ projects: [{ project_id: 'demo' }] }), /填写仓库标识/);
  for (const repo of ['a/b/c', 'file:///demo', 'a/.ssh', 'a/', 'a/demo..path']) {
    assert.throws(() => parse({ projects: [{ project_id: 'demo', repo }] }), /有效的公开仓库/);
  }
});

test('accepts LAN and loopback model URLs, rejects public IPs and gates the native SystemOne contract', () => {
  for (const host of ['10.0.0.2', '127.0.0.1', '192.168.20.1', '172.16.0.1', '172.31.255.254', '100.64.0.2',
    '100.127.255.254', '169.254.1.2', '[::1]', '[fd00::3]', '[fe80::1]', 'brain', 'brain.lan', 'brain.home.arpa']) {
    const route = 'http://' + host + ':8009/v1/systemone';
    assert.equal(parseLocalModelUrl(route), route);
  }
  for (const url of ['ftp://brain.lan', 'https://172.15.1.2', 'https://172.32.1.2', 'http://100.63.1.2', 'http://100.128.0.1',
    'http://8.8.8.8', 'https://model.example.test', 'http://[2001:db8::1]', 'http://user@brain', 'http://brain?secret=1',
    'http://brain#frag', 'http://brain/%62vl_' + 'A'.repeat(43), 'http://brain/%E0%A4%A']) {
    assert.throws(() => parseLocalModelUrl(url), /局域网.*HTTP/, url);
  }
  assert.throws(() => parseLocalModelUrl(true), /局域网小模型地址须填写文本/);
  for (const value of [null, '', '  ', undefined]) assert.equal(parseLocalModelUrl(value), null);
  for (const origin of ['http://127.0.0.1:8009/', 'http://127.0.0.1:8009/v1/systemone']) {
    assert(canUseNativeDiffModel(parseLocalModelUrl(origin)));
  }
  for (const value of [null, 'http://brain.lan:8009/v1/systemone', 'https://127.0.0.1:8009/v1/systemone',
    'http://127.0.0.1:9000/v1/systemone', 'http://127.0.0.1:8009/v1/chat/completions']) {
    assert.equal(canUseNativeDiffModel(parseLocalModelUrl(value)), false);
  }
});
