import test from 'node:test';
import assert from 'node:assert/strict';
import {
  canUseNativeDiffModel, JOIN_CONFIG_LIMIT, parseLocalModelName,
  parseLocalModelUrl, parseVesselJoinConfig, VESSEL_PROJECT_LIMIT,
} from './panel-logic.ts';

const schema = 'bridge-vessel-join-v1';
const loop4 = [127, 0, 0, 1].join('.');
const loop6 = '[' + ['', '', '1'].join(':') + ']';
const draft = { schema, vessel_url: 'https://vessel.example.test', projects: [{ project_id: 'demo', repo: 'docs-team/demo' }] };
const parse = (fields: Record<string, unknown> = {}) => parseVesselJoinConfig(JSON.stringify({ ...draft, ...fields }));

test('imports public connection fields and normalizes origins and the Ed25519 key', () => {
  const lanModel = 'http://' + [192, 168, 20, 1].join('.') + ':8009/v1/systemone';
  assert.deepEqual(parse({
    vessel_url: ' HTTPS://VESSEL.EXAMPLE.TEST:443/ ', intel_url: 'https://intel.example.test:8843/',
    clean_signing_key: 'A1'.repeat(32), local_llm_url: ` ${lanModel} `, local_llm_model: ' example/decision:v2 ',
    projects: [...draft.projects, { project_id: ' next ', repo: 'next' }],
  }), {
    endpoint: 'https://vessel.example.test', intel_endpoint: 'https://intel.example.test:8843',
    clean_signing_key: 'a1'.repeat(32), local_llm_url: lanModel, local_llm_model: 'example/decision:v2',
    projects: [...draft.projects, { project_id: 'next', repo: 'next' }],
  });
  assert.equal(parse({ vessel_url: `http://${loop4}:8791/` }).endpoint, `http://${loop4}:8791`);
  assert.equal(parse({ vessel_url: `http://${loop6}:8791` }).endpoint, `http://${loop6}:8791`);
});

test('omitted, null and blank optional values fall back locally', () => {
  for (const optional of [{}, { intel_url: null, clean_signing_key: null, local_llm_url: null, local_llm_model: null },
    { intel_url: '  ', clean_signing_key: '', local_llm_url: '  ', local_llm_model: ' ' }]) {
    assert.deepEqual(parse({ ...optional, projects: [] }), {
      endpoint: draft.vessel_url, intel_endpoint: null, clean_signing_key: null,
      local_llm_url: null, local_llm_model: null, projects: [],
    });
  }
});

test('reports malformed JSON, wrong shapes and missing required fields in Chinese', () => {
  for (const text of ['{', ' ', '{"schema":}']) assert.throws(() => parseVesselJoinConfig(text), /有效的 JSON/);
  for (const text of ['null', '[]', '123', '"hello"']) assert.throws(() => parseVesselJoinConfig(text), /JSON 对象/);
  for (const value of [undefined, null, 'v1']) assert.throws(() => parse({ schema: value }), /schema/);
  for (const value of [undefined, null, '  ']) assert.throws(() => parse({ vessel_url: value }), /缺少舰艇地址/);
  assert.throws(() => parse({ vessel_url: 123 }), /填写文本/);
  assert.throws(() => parse({ intel_url: {} }), /Intel 地址/);
  for (const value of [null, undefined, 'demo', { project_id: 'demo' }]) assert.throws(() => parse({ projects: value }), /JSON 数组/);
  assert.throws(() => parse({ clean_signing_key: 'a1' }), /Ed25519/);
  assert.throws(() => parse({ clean_signing_key: 123 }), /清理签名公钥/);
  assert.throws(() => parseVesselJoinConfig(' '.repeat(JOIN_CONFIG_LIMIT + 1)), /过长/);
});

test('rejects invalid or credential-bearing Vessel and Intel origins', () => {
  for (const vessel_url of [
    'javascript:alert(1)', 'file:///path', 'http://vessel.example.test', 'http://localhost', '//vessel.example.test',
    'https:///vessel.example.test', 'https://vessel.example.test/pod', 'https://vessel.example.test?', 'https://vessel.example.test#',
    'https://user:pass' + '@' + 'vessel.example.test', 'https://' + '@' + 'vessel.example.test', 'https://not a host',
    'https://vessel.example.test\\bad', 'https://[broken', 'https://vessel.example.test:65536', 'https://%41%',
  ]) assert.throws(() => parse({ vessel_url }), /HTTPS 源地址/, vessel_url);
  assert.throws(() => parse({ intel_url: 'ws://intel.example.test:443' }), /Intel 地址/);
});

test('rejects mixed-in tokens, private keys, local paths and unexpected keys without reflecting them', () => {
  const token = 'bvl_' + 'A'.repeat(43);
  const keyMarker = '-----BEGIN ' + 'OPENSSH PRIVATE KEY-----';
  for (const [fields, message] of [
    [{ token }, /疑似个人令牌/],
    [{ vessel_url: 'https://' + token + '.example.test' }, /疑似个人令牌/],
    [{ projects: [{ project_id: 'demo', repo: 'demo', member_token: '' }] }, /移除令牌/],
    [{ projects: [{ project_id: 'demo', repo: 'demo', path: '/fixture/repo/project' }] }, /本机路径/],
    [{ ['__proto__']: { polluted: true } }, /未知字段/],
    [{ personal_token: null }, /未知字段/],
    [{ clean_signing_key: keyMarker }, /私钥/],
  ] as const) assert.throws(() => parse(fields), (error: Error) => message.test(error.message) && !error.message.includes(token));
  const canonical = JSON.stringify({ ...draft, vessel_url: 'https://' + token + '.example.test' });
  assert.throws(() => parseVesselJoinConfig(canonical.slice(0, -1) + ',"vessel_url":"https://vessel.example.test"}'), /疑似个人令牌/);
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

test('accepts LAN/loopback HTTP and HTTPS model URLs, blocks link-local SSRF and validates model names', () => {
  const ip = (...octets: number[]) => octets.join('.');
  for (const host of [
    ip(10, 0, 0, 2), loop4, ip(192, 168, 20, 1), ip(172, 16, 0, 1), ip(172, 31, 255, 254),
    ip(100, 64, 0, 2), ip(100, 127, 255, 254), loop6, 'localhost',
  ]) {
    const route = 'http://' + host + ':8009/v1/systemone';
    assert.equal(parseLocalModelUrl(route), route);
    assert.equal(canUseNativeDiffModel(route), true);
  }
  assert.equal(parseLocalModelUrl('https://model.example.test/v1/systemone'), 'https://model.example.test/v1/systemone');
  assert.equal(canUseNativeDiffModel('https://model.example.test/v1/systemone'), true);
  for (const url of [
    'ftp://model.example.test',
    'http://' + ip(169, 254, 169, 254) + '/latest/meta-data',
    'http://[fe80::1]:8009/v1/systemone',
    'http://[fd00::3]:8009/v1/systemone',
    'http://brain.example.test:8009/v1/systemone',
    'http://' + ip(172, 15, 1, 2),
    'http://' + ip(172, 32, 1, 2),
    'http://' + ip(100, 63, 1, 2),
    'http://' + ip(100, 128, 0, 1),
    'http://' + ip(8, 8, 8, 8),
    'http://[2001:db8::1]',
    'http://user' + '@localhost:8009',
    'http://localhost:8009?secret=1',
    'http://localhost:8009#frag',
    'http://localhost:8009/%62vl_' + 'A'.repeat(43),
    'https://model.example.test/%2562vl_' + 'A'.repeat(43),
  ]) {
    assert.throws(() => parseLocalModelUrl(url), /局域网.*HTTP/, url);
    assert.equal(canUseNativeDiffModel(url), false);
  }
  assert.throws(() => parseLocalModelUrl(true), /局域网小模型地址须填写文本/);
  for (const value of [null, '', '  ', undefined]) assert.equal(parseLocalModelUrl(value), null);
  assert.equal(canUseNativeDiffModel(null), false);
  assert.equal(parseLocalModelName(' example/model:v2 '), 'example/model:v2');
  assert.equal(parseLocalModelName('  '), null);
  for (const bad of ['bad model', 'bvl_' + 'A'.repeat(43), 'a'.repeat(129)]) {
    assert.throws(() => parseLocalModelName(bad), /本地模型名称/);
  }
});
