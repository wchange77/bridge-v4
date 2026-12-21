"""Compare a locally assembled package with its tested shell without installing it."""
from pathlib import Path, PurePosixPath
from hashlib import sha256
import json
import os
import subprocess
import tarfile

ROOT = Path(__file__).resolve().parents[1]


def digest(stream):
    out = sha256()
    for block in iter(lambda: stream.read(1024 * 1024), b''):
        out.update(block)
    return out.hexdigest()


def check(shell, entries):
    pending = {path.relative_to(shell).as_posix() for path in shell.rglob('*')
               if path.is_symlink() or path.is_file()}
    required = {'bridge-vessel', 'chrome-sandbox', 'resources/app.asar',
                'resources/remote-daemon/release-manifest.json',
                'resources/agent-net/cindy-agent-net.node'}
    if not required <= pending:
        raise ValueError('Incomplete Linux shell')
    count, asar = len(pending), None
    prefix = PurePosixPath('usr/lib/bridge-vessel')
    for entry in entries:
        path = PurePosixPath(entry.name)
        if path.is_absolute() or '..' in path.parts:
            raise ValueError('Invalid package path')
        if prefix in path.parents and entry.isdir() and entry.mode & 0o005 != 0o005:
            raise ValueError('Inaccessible package directory: ' + str(path))
        if entry.isdir() or prefix not in path.parents:
            continue
        name = path.relative_to(prefix).as_posix()
        if name not in pending:
            raise ValueError('Unexpected or duplicate shell file: ' + name)
        pending.remove(name)
        src = shell / name
        if entry.uid != 0 or entry.gid != 0:
            raise ValueError('Unexpected package owner: ' + name)
        if src.is_symlink():
            if not entry.issym() or os.readlink(src) != entry.linkname:
                raise ValueError('Changed symbolic link: ' + name)
            continue
        if not entry.isfile() or entry.size != src.stat().st_size:
            raise ValueError('Changed file type or length: ' + name)
        mode = 0o4755 if name == 'chrome-sandbox' else (src.stat().st_mode & 0o755)
        if name in {'resources/' + x for x in (
                'bridge-connector.cjs', 'Cindy-LICENSE', 'Cindy-NOTICE', 'crush-tray.png', 'companion-preset-avatars/cindy.png',
                'app-icons/cat.png', 'app-icons/mark-dark.png', 'app-icons/mark-light.png',
                'app-icons/wordmark-dark.png', 'app-icons/wordmark-light.png')}:
            mode = 0o644
        if entry.mode & 0o004 == 0:
            raise ValueError('Inaccessible installed file: ' + name)
        if entry.mode != mode:
            raise ValueError('Changed package mode: ' + name)
        with src.open('rb') as original, entries.extractfile(entry) as packed:
            checksum = digest(packed)
            if checksum != digest(original):
                raise ValueError('Package content differs: ' + name)
            if name == 'resources/app.asar':
                asar = checksum
    if pending:
        raise ValueError('Missing shell files: ' + str(len(pending)))
    return count, asar


def verify():
    work = ROOT / '.work'
    version = json.loads((ROOT / 'cindy/version.json').read_text(encoding='utf8'))['desktop']
    package = work / 'ship' / ('bridge_' + version + '_amd64.deb')
    for key, expected in [('Package', 'bridge'), ('Architecture', 'amd64'), ('Version', version)]:
        actual = subprocess.check_output(['dpkg-deb', '-f', package, key], text=True).strip()
        if actual != expected:
            raise ValueError('Unexpected package ' + key)
    with subprocess.Popen(['dpkg-deb', '--fsys-tarfile', package], stdout=subprocess.PIPE) as proc:
        with tarfile.open(fileobj=proc.stdout, mode='r|', bufsize=1024 * 1024) as entries:
            count, asar = check(work / 'build-100/linux-shell', entries)
        while proc.stdout.read(1024 * 1024):
            pass
        if proc.wait() != 0:
            raise ValueError('Cannot read package')
    print('Linux', version, 'verified', count, 'shell entries, app.asar', asar)


if __name__ == '__main__':
    verify()
