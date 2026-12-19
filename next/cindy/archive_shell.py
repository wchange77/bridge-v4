"""Package unsigned Windows and macOS QA shells without installing or signing them."""
import argparse
from hashlib import sha256
import gzip
import json
import os
from pathlib import Path, PureWindowsPath
import shutil
import stat
import subprocess
import tarfile
import tempfile
import unicodedata
import zipfile

ROOT = Path(__file__).resolve().parents[1]
# Leave room for the user's extraction directory on machines where the
# built-in ZIP reader still rejects long paths. Count UTF-16 code units.
WIN_RELATIVE_LIMIT = 180
WIN_DEVICES = {'CON', 'PRN', 'AUX', 'NUL', 'CONIN$', 'CONOUT$'} | {
    prefix + number for prefix in ('COM', 'LPT') for number in '123456789¹²³'
}


def check_windows_name(name):
    if len(name.encode('utf-16-le')) // 2 > WIN_RELATIVE_LIMIT:
        raise ValueError('Windows archive path too long: ' + name)
    for part in name.split('/'):
        if (not part or part.endswith((' ', '.')) or part.split('.')[0].rstrip().upper() in WIN_DEVICES
                or any(c in '<>:"|?*\\' or ord(c) < 32 for c in part)):
            raise ValueError('Invalid Windows archive name')


def inventory(root, platform):
    files = {}
    folded = set()
    for path in sorted(root.rglob('*')):
        name = path.relative_to(root).as_posix()
        key = unicodedata.normalize('NFD', name).casefold()
        if (key in folded or '\\' in name or PureWindowsPath(name).drive
                or any(part.casefold() in {'.git', '.env', '.ds_store', '__macosx'} for part in path.relative_to(root).parts)):
            raise ValueError('Non-portable archive path')
        if platform == 'win':
            check_windows_name(name)
        folded.add(key)
        if path.is_symlink():
            target = os.readlink(path)
            resolved = path.resolve(strict=True)
            if (platform != 'mac' or os.path.isabs(target) or PureWindowsPath(target).drive
                    or resolved == root or not resolved.is_relative_to(root)):
                raise ValueError('Unexpected archive link')
        elif not (path.is_file() or path.is_dir()):
            raise ValueError('Unexpected file type')
        files[name] = path
    return files


def write(dst, files, platform):
    if platform == 'win':
        with zipfile.ZipFile(dst, 'x', compression=zipfile.ZIP_DEFLATED, compresslevel=3) as archive:
            for name, path in files.items():
                # Reproducible upstream assets can use the Unix epoch, before ZIP's lower bound.
                info = zipfile.ZipInfo.from_file(path, name, strict_timestamps=False)
                info.date_time = (1980, 1, 1, 0, 0, 0)
                if path.is_dir():
                    archive.writestr(info, b'')
                else:
                    info.compress_type = zipfile.ZIP_DEFLATED
                    with path.open('rb') as src, archive.open(info, 'w') as out:
                        shutil.copyfileobj(src, out, 1024 * 1024)
        return
    with dst.open('xb') as raw, gzip.GzipFile(filename='', mode='wb', fileobj=raw, mtime=0, compresslevel=3) as compressed:
        with tarfile.open(fileobj=compressed, mode='w|', dereference=False) as archive:
            for name, path in files.items():
                info = archive.gettarinfo(str(path), name)
                info.mtime = info.uid = info.gid = 0
                info.uname = info.gname = ''
                if info.isfile():
                    with path.open('rb') as src:
                        archive.addfile(info, src)
                elif info.issym() or info.isdir():
                    archive.addfile(info)
                else:
                    raise ValueError('Unexpected tar member')


def digest(stream):
    h = sha256()
    for data in iter(lambda: stream.read(1024 * 1024), b''):
        h.update(data)
    return h.hexdigest()


def verify(dst, files, platform):
    pending = dict(files)
    win = platform == 'win'
    with (zipfile.ZipFile(dst) if win else tarfile.open(dst, 'r|gz')) as archive:
        for item in archive.infolist() if win else archive:
            name = item.filename.removesuffix('/') if win else item.name
            path = pending.pop(name, None)
            if path is None:
                raise ValueError('Unknown or duplicate archive member')
            if path.is_symlink():
                if win or not item.issym() or item.linkname != os.readlink(path):
                    raise ValueError('Changed link ' + name)
                continue
            if (item.is_dir() if win else item.isdir()) != path.is_dir():
                raise ValueError('Changed type ' + name)
            if not win and item.mode != stat.S_IMODE(path.stat().st_mode):
                raise ValueError('Changed mode ' + name)
            if path.is_dir():
                continue
            if not win and not item.isfile():
                raise ValueError('Invalid member ' + name)
            with path.open('rb') as src, (archive.open(item) if win else archive.extractfile(item)) as copy:
                if digest(copy) != digest(src):
                    raise ValueError('Changed file ' + name)
    if pending:
        raise ValueError('Incomplete archive')


def package(platform, check):
    version = json.loads((ROOT / 'cindy/version.json').read_text(encoding='utf8'))['desktop']
    source = ROOT / '.work/build-100' / (platform + '-shell')
    subprocess.run(['node', str(ROOT / 'cindy/verify.cjs'), platform], check=True)
    files = inventory(source, platform)
    suffix = 'windows-x64-unsigned.zip' if platform == 'win' else 'macos-arm64-unsigned.tar.gz'
    dst = ROOT / '.work/ship' / ('crush-' + version + '-' + suffix)
    if check:
        verify(dst, files, platform)
    else:
        dst.parent.mkdir(exist_ok=True)
        with tempfile.TemporaryDirectory(dir=dst.parent) as tmp:
            temp = Path(tmp) / dst.name
            write(temp, files, platform)
            verify(temp, files, platform)
            os.replace(temp, dst)
    with dst.open('rb') as data:
        print('Verified', len(files), 'members', digest(data), dst.name)


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('platform', choices=['win', 'mac'])
    parser.add_argument('--check', action='store_true', help='Only verify an existing local archive')
    args = parser.parse_args()
    package(args.platform, args.check)
