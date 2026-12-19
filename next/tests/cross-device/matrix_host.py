"""Ephemeral peer bootstrap. Read a single digest-checked test payload on stdin."""
import base64
import hashlib
import io
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile
import zipfile


def check(value):
    if not value:
        raise ValueError('unexpected matrix fixture')


def content(item):
    value = base64.b64decode(item['data'], validate=True)
    check(len(value) <= 1_000_000 and hashlib.sha256(value).hexdigest() == item['hash'])
    return value


def control_surface(root, item):
    """Only staged N-API PTY binaries and the in-memory fixture's JPEG codec."""
    with zipfile.ZipFile(io.BytesIO(content(item))) as archive:
        names = archive.namelist()
        check(0 < len(names) == len(set(names)) <= 24)
        check(sum(i.file_size for i in archive.infolist()) < 5_000_000)
        for name in names:
            check(re.fullmatch(r'(?:pty|codec)/(?:[a-zA-Z0-9_-]+/)*[.a-zA-Z0-9_-]+', name))
            check('..' not in name and not name.endswith('/'))
            if name.endswith('.node') or name.endswith('spawn-helper'):
                expected = {
                    'darwin': ['pty/prebuilds/darwin-arm64/pty.node', 'pty/prebuilds/darwin-arm64/spawn-helper'],
                    'win32': ['pty/prebuilds/win32-x64/conpty.node', 'pty/prebuilds/win32-x64/conpty_console_list.node'],
                    'linux': ['pty/build/Release/pty.node'],
                }
                check(name in expected[sys.platform])
            else:
                check(name == 'pty/factory.mjs' or name.endswith(('.js', 'LICENSE', 'ThirdPartyNotices.txt')))
            target = root/'surface'/name
            target.parent.mkdir(parents=True, exist_ok=True)
            mode = 0o700 if name.endswith('/spawn-helper') else 0o600
            with os.fdopen(os.open(target, os.O_WRONLY | os.O_CREAT | os.O_EXCL, mode), 'wb') as output:
                output.write(archive.read(name))


def client(settings):
    node = shutil.which('node')
    if sys.platform == 'darwin':
        nodes = [f for f in (Path.home()/'.nvm/versions/node').glob('v*/bin/node')
                 if os.access(f, os.X_OK) and re.fullmatch(r'v\d+\.\d+\.\d+', f.parents[1].name)]
        node = max(nodes, key=lambda f: tuple(map(int, f.parents[1].name[1:].split('.'))))
    node = Path(node).resolve(strict=True)
    folder = Path(settings['scratch'])
    check(folder.is_absolute() and folder.is_dir())
    if sys.platform == 'darwin':
        check(str(folder.resolve()).startswith('/Volumes/') and folder.name == 'tmp')
    if os.name == 'nt':
        check(folder.drive.lower() != os.environ['SystemDrive'].lower())
    check(re.fullmatch('station-[abcd]', settings['device']))
    check(1024 <= settings['port'] <= 65535)
    check(re.fullmatch(r'bvl_[A-Za-z0-9_-]{43}', settings['fixture']))
    with tempfile.TemporaryDirectory(prefix='crush-qa-', dir=folder) as temp:
        root = Path(temp).resolve()
        bundle = root/'bundle'
        with zipfile.ZipFile(io.BytesIO(content(settings['bundle']))) as archive:
            check(len(archive.namelist()) == len(set(archive.namelist())) <= 128)
            hashes = dict(reversed(row.split()) for row in archive.read('SHA256SUMS').decode().splitlines())
            check(set(archive.namelist()) == set(hashes) | {'SHA256SUMS'})
            for name, digest in hashes.items():
                check(re.fullmatch(r'[A-Za-z0-9._/-]+', name) and '..' not in name and not name.startswith('/'))
                check(archive.getinfo(name).file_size < 1_000_000)
                data = archive.read(name)
                check(hashlib.sha256(data).hexdigest() == digest)
                target = bundle/name
                target.parent.mkdir(parents=True, exist_ok=True)
                target.write_bytes(data)
        (root/'matrix-peer.cjs').write_bytes(content(settings['peer']))
        binary = root/'.local/bin'
        binary.mkdir(parents=True)
        if 'surface' in settings:
            check('codex' not in settings and (bundle/'control.cjs').is_file())
            control_surface(root, settings['surface'])
        else:
            source = content(settings['codex'])
            if sys.platform == 'darwin':
                (binary/'fixture.cjs').write_bytes(source)
            elif os.name == 'nt':
                package = binary/'node_modules/@openai/codex'
                package.mkdir(parents=True)
                (binary/'codex.cmd').write_bytes(b'@exit /b 37\r\n')
                (package/'package.json').write_bytes(b'{"name":"@openai/codex","bin":{"codex":"codex.cjs"}}')
                (package/'codex.cjs').write_bytes(source)
            else:
                with os.fdopen(os.open(binary/'codex', os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o700), 'wb') as output:
                    output.write(b'#!' + str(node).encode() + b'\n' + source)
        state = (root if os.name == 'nt' else root/'Library/Application Support'
                 if sys.platform == 'darwin' else root/'.local/share')
        binding = state/'work.bridge.desktop/vessel-session.json'
        binding.parent.mkdir(parents=True)
        with os.fdopen(os.open(binding, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600), 'w') as out:
            json.dump(dict(endpoint='http://127.0.0.1:' + str(settings['port']), token=settings['fixture']), out)
        env = {k: os.environ[k] for k in ('SystemRoot', 'WINDIR', 'SystemDrive', 'ComSpec', 'PATHEXT',
                                           'OS', 'PROCESSOR_ARCHITECTURE') if k in os.environ}
        directories = [str(binary), str(node.parent)]
        if (bundle/'workflow.cjs').is_file():
            # Only a Git executable already installed on the test machine.
            # The fixture supplies the profile and never fetches or pushes.
            git = shutil.which('git')
            if not git and os.name == 'nt':
                git = next((str(Path(os.environ[key])/'Git/cmd/git.exe')
                            for key in ('ProgramFiles','ProgramW6432') if key in os.environ
                            and (Path(os.environ[key])/'Git/cmd/git.exe').is_file()), None)
            check(git and Path(git).is_absolute() and Path(git).is_file())
            directories.append(str(Path(git).resolve(strict=True).parent))
        directories.extend([str(Path(env['SystemRoot'])/'System32')] if os.name == 'nt' else ['/usr/bin', '/bin'])
        for key in ('HOME', 'USERPROFILE', 'TEMP', 'TMP', 'TMPDIR', 'APPDATA', 'LOCALAPPDATA'):
            env[key] = str(root)
        env.update(LANG='en_US.UTF-8', PATH=os.pathsep.join(directories))
        result = subprocess.run([str(node), str(root/'matrix-peer.cjs'), settings['device']],
                                cwd=root, env=env, stderr=subprocess.DEVNULL, timeout=1200)
        check(result.returncode == 0)


if __name__ == '__main__':
    try:
        if os.name != 'nt':
            os.umask(0o077)
        print('BOOT ' + os.environ.get('SSH_CONNECTION', '0 0 local 0').split()[2], flush=True)
        client(json.loads(sys.stdin.buffer.readline(2_000_000)))
    except Exception as error:
        tb = error.__traceback__
        while tb.tb_next and tb.tb_next.tb_frame.f_code.co_filename == tb.tb_frame.f_code.co_filename:
            tb = tb.tb_next
        print('MATRIX ' + json.dumps({'ok': False, 'reason': type(error).__name__,
                                      'source': tb.tb_lineno}), flush=True)
        raise SystemExit(1)
