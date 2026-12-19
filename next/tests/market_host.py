"""Check one committed catalog inside disposable host storage. Never run plugin code."""
import argparse
import hashlib
import json
import os
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / 'catalog'))
from crush_catalog import catalog, snapshot


def check(repo, expected):
    result = catalog(repo)
    revision = result['revision']
    if result['skipped'] or not result['items'] or (expected and expected != revision):
        raise ValueError('Unexpected catalog snapshot')
    with tempfile.TemporaryDirectory(dir=ROOT / '.work', prefix='market-check-') as temp:
        dest = Path(temp)
        entries = []
        for row in result['items']:
            item, packed = snapshot(repo, revision, row['id'])
            if row != item or hashlib.sha256(packed).hexdigest() != row['digest']:
                raise ValueError('Catalog digest mismatch')
            (dest / (row['id'] + '.crush')).write_bytes(packed)
            entries.append({k: row[k] for k in ('id', 'version', 'digest', 'tools')})
        (dest / 'input.json').write_text(json.dumps(entries), encoding='utf8')
        env = {k: os.environ[k] for k in (
            'PATH', 'LANG', 'ELECTRON_OVERRIDE_DIST_PATH', 'CINDY_SOURCE', 'SystemRoot',
            'SystemDrive', 'ComSpec', 'PATHEXT') if k in os.environ}
        env.update(HOME=temp, USERPROFILE=temp, TMPDIR=temp, TMP=temp, TEMP=temp,
                   XDG_CONFIG_HOME=temp, XDG_CACHE_HOME=temp, CINDY_AUTH_REGION='global',
                   VITE_CINDY_AUTH_REGION='global')
        subprocess.run(['node', str(ROOT / 'tests/host.cjs'), '--market-fixture', temp],
                       cwd=temp, env=env, check=True, timeout=480)
        print('Catalog revision', revision)


if __name__ == '__main__':
    parser = argparse.ArgumentParser()
    parser.add_argument('repo', type=Path)
    parser.add_argument('--expected')
    options = parser.parse_args()
    check(options.repo.resolve(strict=True), options.expected)
