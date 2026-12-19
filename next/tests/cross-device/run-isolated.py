"""Run one locally built, verified public probe with a disposable user profile.

This isolates configuration and paths, not native OS privileges. Only run probes
generated from a trusted checkout, with the digest recorded at the build host.
No remote transport or account lookup is involved.
"""
import argparse
import hashlib
import os
from pathlib import Path
import shutil
import subprocess
import tempfile


def check(blob, digest, node):
    if len(blob) > 2_000_000 or hashlib.sha256(blob).hexdigest() != digest:
        raise ValueError('Unexpected test artifact')
    binary = Path(node).resolve(strict=True)
    if not binary.is_file():
        raise ValueError('Expected a Node executable')
    with tempfile.TemporaryDirectory(prefix='crush-public-') as temp:
        root = Path(temp).resolve()
        script = root / 'probe.cjs'
        with script.open('xb') as out:
            out.write(blob)
        env = {k: os.environ[k] for k in (
            'SystemRoot', 'WINDIR', 'SystemDrive', 'ComSpec', 'PATHEXT', 'OS',
            'PROCESSOR_ARCHITECTURE'
        ) if k in os.environ}
        folders = [str(binary.parent)]
        if os.name == 'nt':
            folders.append(str(Path(env['SystemRoot']) / 'System32'))
        else:
            folders.extend(['/usr/bin', '/bin'])
        for key in ('HOME', 'USERPROFILE', 'TEMP', 'TMP', 'TMPDIR', 'APPDATA', 'LOCALAPPDATA'):
            env[key] = str(root)
        env.update(LANG='en_US.UTF-8', PATH=os.pathsep.join(folders))
        result = subprocess.run([str(binary), str(script)], cwd=root, env=env,
                                timeout=90, capture_output=True)
        markers = [entry for entry in result.stdout.decode('utf8', errors='replace').splitlines()
                   if entry.startswith(('NATIVE_CORE_', 'RUNTIME_UPGRADE_', 'HISTORY_PROBE_', 'APPROVAL_LOCK_'))]
        for entry in markers:
            print(entry[:224])
        valid = ('NATIVE_CORE_OK ', 'RUNTIME_UPGRADE_OK ', 'HISTORY_PROBE_OK ', 'APPROVAL_LOCK_OK ')
        return 0 if result.returncode == 0 and len(markers) == 1 and markers[0].startswith(valid) else 1


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('probe', type=Path)
    parser.add_argument('sha256')
    parser.add_argument('--node', default=shutil.which('node'))
    args = parser.parse_args()
    if not args.node:
        parser.error('Please specify --node')
    if args.probe.stat().st_size > 2_000_000:
        parser.error('Unexpected test artifact size')
    raise SystemExit(check(args.probe.read_bytes(), args.sha256, args.node))
