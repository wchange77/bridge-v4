const hash = /^[a-f0-9]{64}$/;
const entry = /^crush-(agy|claude|codex|deepseek|gemini|history|vessel|net-kit)-(\d+\.\d+\.\d+)\.crush$/;
const harnesses = { agy: 'agy', codex: 'codex', deepseek: 'dsh', gemini: 'gemini' };
function invalid() { throw new TypeError('Invalid bundled release'); }

export function releases(artifacts, previous) {
  const ids = new Set();
  const result = Object.entries(artifacts).map(([file, digest]) => {
    const match = entry.exec(file);
    if (!match || typeof digest !== 'string' || !hash.test(digest)) invalid();
    const [, component, version] = match;
    const id = component === 'net-kit' ? 'crush-net-kit' : 'bridge-' + component;
    if (ids.has(id)) invalid();
    ids.add(id);
    const known = previous[id] ?? [];
    if (!Array.isArray(known) || known.some(x => typeof x !== 'string' || !hash.test(x))) invalid();
    return Object.freeze({ id, version, file, digest, known: Object.freeze([...known]),
      harness: harnesses[component] ?? null, ui: ['history', 'net-kit'].includes(component) });
  });
  return Object.freeze(result);
}

function newer(next, old) {
  if (typeof old !== 'string' || !/^\d+\.\d+\.\d+$/.test(old)) return false;
  const a = next.split('.').map(Number);
  const b = old.split('.').map(Number);
  if (![...a, ...b].every(Number.isSafeInteger)) return false;
  for (let i = 0; i < 3; i++) if (a[i] !== b[i]) return a[i] > b[i];
  return false;
}

export function decide(release, installed, seen) {
  if (!installed) return seen ? 'removed' : 'install';
  if (installed.id !== release.id || installed.ambiguous) return 'foreign';
  if (!installed.enabled) return 'disabled';
  if (!installed.approved || installed.retired) return 'unapproved';
  if (installed.digest === release.digest && installed.version === release.version) return 'current';
  if (!release.known.includes(installed.digest) || !newer(release.version, installed.version)) return 'foreign';
  return 'upgrade';
}

function unchanged(a, b) {
  if (!a || !b) return a === b;
  return ['id', 'instance', 'revision', 'digest', 'version', 'approved', 'retired', 'enabled', 'ambiguous']
    .every(key => a[key] === b[key]);
}

export async function reconcile(catalog, ports) {
  const seen = await ports.readSeen();
  if (!Array.isArray(seen) || seen.length > 512 || !seen.every(id =>
    typeof id === 'string' && /^[a-z0-9_-]{1,96}$/.test(id))) invalid();
  const known = new Set(seen);
  const results = [];
  for (const release of catalog) {
    ports.assertCurrent();
    const { id } = release;
    const remember = async () => {
      if (known.has(id)) return;
      if (known.size >= 512) invalid();
      ports.assertCurrent();
      await ports.writeSeen([...known, id]);
      known.add(id);
    };
    let status = 'failed';
    try {
      const found = ports.read(release);
      const prior = found === null ? null : Object.freeze({ ...found });
      status = decide(release, prior, known.has(id));
      if (status === 'install' || status === 'upgrade') {
        const check = () => {
          ports.assertCurrent();
          if (!unchanged(prior, ports.read(release))) throw new Error('PLUGIN_CHANGED');
        };
        const artifact = await ports.inspect(release);
        check();
        if (artifact.id !== id || artifact.version !== release.version || artifact.digest !== release.digest) invalid();
        await remember();
        check();
        const cancelUnplaced = async () => {
          check();
          if (prior !== null || !known.has(id)) invalid();
          await ports.writeSeen([...known].filter(key => key !== id));
          known.delete(id);
          throw new Error('PLUGIN_NOT_PLACED');
        };
        const outcome = await ports.apply(release, prior, check, cancelUnplaced);
        ports.assertCurrent();
        if (outcome === 'busy' && prior) status = 'deferred';
        else {
          if (outcome !== 'committed' || decide(release, ports.read(release), true) !== 'current') invalid();
          status = prior ? 'updated' : 'installed';
        }
      }
      await remember();
      ports.assertCurrent();
    } catch {
      ports.assertCurrent();
      status = 'failed';
    }
    results.push(Object.freeze({ id, status }));
  }
  return Object.freeze(results);
}
