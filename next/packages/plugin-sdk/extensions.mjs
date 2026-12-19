export const EXTENSION_PROTOCOL = 1;
const areas = {
  workspace: /^(?:bridge-history|crush-(?:workbench|auto-pin|open-in|idid))$/,
  agents: /^(?:bridge-(?:agy|gemini|deepseek|claude|codex)|crush-(?:pi|subagent-router|hermes-acp|eval-lab|external-mcp-pack|prompt-optimizer))$/,
  devices: /^(?:bridge-vessel|crush-(?:net-kit|herdr-ssh))$/,
  knowledge: /^crush-(?:learngraph|kioku|misakanet|web-search)$/,
  development: /^crush-(?:pstack|ponytail|helix|golden-ops|decision-karpo|cotouch|github|git-workflow|upstream-sentinel)$/,
  documents: /^crush-(?:dictation|creative-pack|artifact|mermaid|tencent-docs)$/,
  automation: /^crush-(?:ntfy|idle-alarm|renewal-radar|ticktick|buddy-workflow|carlos-flow|hooks)$/,
  system: /^crush-(?:aegis|env-vault|hide-go|cage-airlock|ffsb-guard)$/,
};
export function areaOf(id) {
  return Object.keys(areas).find(key => areas[key].test(id)) ?? 'other';
}
const kinds = ['ui', 'tool', 'agent', 'service'];
const launches = ['on-demand', 'resident'];
const platforms = ['linux', 'darwin', 'win32'];
const slug = /^[a-zA-Z0-9][a-zA-Z0-9_.:-]{0,127}$/;
const version = /^\d{1,8}(?:\.\d{1,8}){0,3}(?:-[\w.-]{1,64})?$/;
const object = value => !!value && typeof value === 'object' && !Array.isArray(value);
function requireValue(value) {
  if (!value) throw new TypeError('Invalid extension declaration');
}
function names(values) {
  requireValue(Array.isArray(values) && values.length <= 256);
  const copy = Array.from(values);
  requireValue(copy.every(x => typeof x === 'string' && slug.test(x)) && new Set(copy).size === copy.length);
  return Object.freeze(copy);
}
function has(value) {
  return Array.isArray(value) ? value.length > 0 : object(value) ? Object.keys(value).length > 0 : !!value;
}
function faces(raw, mapping) {
  return Object.keys(mapping).filter(key => mapping[key].some(field => has(raw[field])));
}
function declaration(raw) {
  requireValue(object(raw) && kinds.includes(raw.kind) && typeof raw.id === 'string' && slug.test(raw.id));
  requireValue(typeof raw.version === 'string' && version.test(raw.version));
  requireValue(launches.includes(raw.launch) && (raw.worker === null || launches.includes(raw.worker)));
  requireValue(raw.idleSeconds === null || (raw.worker === 'on-demand' &&
    Number.isSafeInteger(raw.idleSeconds) && raw.idleSeconds >= 30 && raw.idleSeconds <= 3600));
  requireValue(['local-profile', 'plugin-private', 'host-managed'].includes(raw.data));
  requireValue(raw.minimum === null || (typeof raw.minimum === 'string' && version.test(raw.minimum)));
  const supported = names(raw.platforms);
  requireValue(supported.every(x => platforms.includes(x)));
  return Object.freeze({
    protocol: EXTENSION_PROTOCOL, id: raw.id, version: raw.version, kind: raw.kind,
    launch: raw.launch, worker: raw.worker, idleSeconds: raw.idleSeconds, idle: raw.idle,
    permissions: names(raw.permissions), capabilities: names(raw.capabilities),
    surfaces: names(raw.surfaces), tools: names(raw.tools), dependencies: names(raw.dependencies),
    data: raw.data, platforms: supported, health: 'passive', minimum: raw.minimum,
  });
}

export function describeGhost(raw) {
  requireValue(object(raw) && [2, 3].includes(raw.schemaVersion));
  requireValue(raw.node === undefined || object(raw.node));
  const tools = (raw.tools ?? []).map(tool => tool.name);
  const worker = raw.node ? raw.node.lifecycle ?? 'on-demand' : null;
  requireValue(worker === 'on-demand' || raw.node?.idleTimeoutSeconds === undefined);
  const agent = has(raw.harnesses) || raw.id === 'bridge-claude' || raw.id === 'crush-pi';
  const service = raw.id === 'bridge-vessel' || has(raw.imEntrance) || worker === 'resident';
  const kind = agent ? 'agent' : service ? 'service' : tools.length || worker ? 'tool' : 'ui';
  return declaration({
    id: raw.id, version: raw.version, kind, launch: raw.launch ?? 'on-demand', worker,
    idleSeconds: worker === 'on-demand' ? raw.node.idleTimeoutSeconds ?? 120 : null,
    idle: worker === 'resident' ? 'until-disabled' : worker ? 'timeout' : 'host-managed',
    minimum: raw.minCindyVersion ?? null, platforms: [], dependencies: [],
    permissions: [
      ...faces(raw, {
        'process:local': ['node'], network: ['network'], files: ['fs'], storage: ['library'],
        events: ['subscribe', 'routineEvents'], notifications: ['notify'], automation: ['agent'],
        'device-sync': ['deviceSync'], workspace: ['workspace'], screen: ['liveScreen'],
        browser: ['browserExtension'], 'session-context': ['sessionContext'], 'file-opener': ['fileOpener'],
        models: ['models'], harness: ['harnesses'], skill: ['skill'], 'mcp-ui': ['mcpApps'],
        'host-agent': ['cindy'], mail: ['mail', 'mailReader'], 'file-picker': ['pick'],
        'im-entrance': ['imEntrance'], simulator: ['iosSimulator'], 'system-prompt': ['systemPrompt'],
      }),
      ...(raw.node?.childSpawn ? ['process:child'] : []),
      ...(has(raw.node?.secretBindings) ? ['secret-bindings'] : []),
      ...(raw.node?.inheritEnv ? ['process:environment'] : []),
    ],
    capabilities: faces(raw, {
      'native-harness': ['harnesses'], commands: ['command'], tools: ['tools'], models: ['models'],
      workflow: ['routineEvents'], storage: ['library'], 'host-ui': ['hostUi', 'panel', 'mainView', 'taskView'],
    }),
    surfaces: faces(raw, {
      chat: ['tools', 'command', 'harnesses', 'card', 'mcpApps'], settings: ['settingsHtml', 'setup'],
      panel: ['panel'], page: ['mainView'], task: ['taskView'], mobile: ['mobile'],
      badge: ['badge'], host: ['hostUi'], preview: ['preview'], im: ['imEntrance'],
      mail: ['mail', 'mailReader'], form: ['form'], confirmation: ['confirm'],
    }),
    tools, data: raw.library ? 'plugin-private' : 'host-managed',
  });
}

export function describeAdapter(meta) {
  requireValue(meta.extension === 'agent' && meta.protocol === EXTENSION_PROTOCOL);
  return declaration({
    id: meta.plugin, version: meta.version, kind: meta.extension, launch: meta.launch,
    worker: meta.transport === 'optional-plugin' ? null : 'on-demand',
    idle: meta.idle, idleSeconds: null, minimum: null,
    permissions: meta.permissions, capabilities: [meta.transport], tools: meta.tools,
    dependencies: meta.dependencies, surfaces: meta.surfaces, data: meta.data, platforms: meta.platforms,
  });
}

export class Activity {
  #counts = new Map();
  #changing = new Set();

  count(key) { return this.#counts.get(key) ?? 0; }

  retain(key) {
    requireValue(typeof key === 'string' && key.length > 0);
    if (this.#changing.has(key)) throw new Error('PLUGIN_BUSY');
    this.#counts.set(key, this.count(key) + 1);
    let held = true;
    return () => {
      if (!held) return;
      held = false;
      const remaining = this.count(key) - 1;
      if (remaining) this.#counts.set(key, remaining);
      else this.#counts.delete(key);
    };
  }

  reserveIdle(key, isBusy) {
    requireValue(typeof key === 'string' && key.length > 0);
    if (this.#changing.has(key) || this.count(key)) return null;
    this.#changing.add(key);
    const release = () => { this.#changing.delete(key); };
    try {
      if (isBusy(key) === false) {
        let held = true;
        return () => { if (held) { held = false; release(); } };
      }
    } catch { release(); return null; }
    release();
    return null;
  }
}
