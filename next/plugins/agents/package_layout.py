"""Explicit allow-list shared by the two independent .crush builders."""
from pathlib import Path
import json
import posixpath
import re

ROOT = Path(__file__).resolve().parents[2]
AGENTS = ('codex', 'gemini', 'antigravity', 'deepseek', 'claude')
ADAPTERS = {}
for source in AGENTS:
    path = ROOT / 'adapters' / source / 'manifest.json'
    if path.resolve() != path:
        raise ValueError("Unexpected adapter source")
    meta = json.loads(path.read_text(encoding='utf8'))
    if (meta['source'] != source or meta['protocol'] != 1 or
            meta['plugin'] not in {'bridge-codex','bridge-gemini','bridge-agy','bridge-deepseek','bridge-claude'}):
        raise ValueError("Unexpected adapter identity")
    ADAPTERS[meta['plugin']] = meta
if len(ADAPTERS) != len(AGENTS):
    raise ValueError("Duplicate adapter identity")

COMMON = ('protocol/index.cjs', 'agent-core/capabilities.cjs')
GATEWAY = ('agent-core/desktop.cjs','permissions/index.cjs','session-core/identity.cjs',
           'session-core/ledger.cjs','session-core/index.cjs')


# Bundles are installed independently. Reject a missing literal CommonJS import
# instead of silently resolving it from another development directory.
_LOCAL = re.compile(r"""\brequire\s*\(\s*(['"])(\.\.?/[^'"\r\n]+)\1\s*\)""")


def check_local_modules(files):
    for name, content in files.items():
        if not name.endswith('.cjs'):
            continue
        text = content.decode('utf-8') if isinstance(content, bytes) else content
        for _, request in _LOCAL.findall(text):
            key = posixpath.normpath(posixpath.join(posixpath.dirname(name), request))
            if key.startswith('../') or key not in files:
                raise ValueError(f'Missing local dependency {request} in {name}')


def modules(folder):
    return COMMON + (() if folder=='bridge-claude' else GATEWAY)


def payload(folder):
    files = ['node/worker.cjs', 'node/resolve.cjs', 'node/adapter.json']
    files.extend('node/packages/' + name for name in modules(folder))
    if folder=='bridge-claude':
        files.extend(['panel.html','panel.css','panel.js','node/claude.cjs'])
    else:
        files.extend(['node/acp.cjs','node/engine.cjs','node/native.cjs','node/spec.json'])
        if folder!='bridge-codex':
            files.append('node/discovery.cjs')
    return files
