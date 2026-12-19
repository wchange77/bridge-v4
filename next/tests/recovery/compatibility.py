"""Replay archived service packages in a temporary Linux user and network namespace."""
from argparse import ArgumentParser
from hashlib import sha256
from io import BytesIO
import json
from pathlib import Path, PurePosixPath
import shutil
import subprocess
from tempfile import TemporaryDirectory
from zipfile import ZipFile

ROOT = Path(__file__).resolve().parents[2]
# Whole zip digests from the accepted releases. An archive cannot authorize itself.
PREVIOUS = {
    "messages-0.7.5": "ee6445bdc50d5d235fb4dd36ea5167e940d7107386dd8697cd75c12156a122c8",
    "messages-0.8.0": "c220bd65efa6586152e6238107843011446346cb12eb549660116e53b6031faa",
    "messages-0.8.5": "36cbf9ea0ecd44a41b7f070d76d7d3adcb9059f77308dfdbb042187491eeb318",
    "messages-0.9.0": "b570b9ff8af4547024c1534229cf377b6e45a09fc14dfa110058a8038570677c",
    "messages-0.9.5": "c2f3d019b0829569a0efb19d9e322554fffe94c002daa9455ca3031dfc89ad4b",
    "messages-0.9.9": "e4d063c86139ab9ed1efde758ecdb6666ae56b0873370da0ade8da14cb34c1b6",
    "runtime-0.6.0": "40fbe12fa20914463818a997c68b0bb86a01a49521f7799d64225e16e13eaf29",
    "runtime-0.6.5": "4079d4c3774d5849de06b02f893864f0e2753350bab7149c1b4ec93a05c6e8de",
    "runtime-0.7.0": "78b04c649f998a541aed785c855c156157198b139e83d791adf25b43daa6674a",
    "runtime-0.7.5": "f6718a272ecaadab80965bb8af020b2be3280bfb9cbd93493f619ecb13bdac4f",
    "runtime-0.8.0": "f2a5299d6dcdb0b96a000b964518da91d83a7906faf6cad89f3e1072d06f2629",
    "runtime-0.8.5": "17e4c849db31c8485c75701827afa67143be6a816759335dce073081648670e3",
    "runtime-0.9.0": "6ba47a1b101856e3b8b5bc818f7ad4b4c1ee29ed6260ffc1e5c10dae89c7e28f",
    "runtime-0.9.5": "5475442642b98f740b334238ff5757137c9868d2d9c2169f664b6d25beedaef9",
    "runtime-0.9.9": "c7849ebc79b8731d2c2eb21cfe6ddeb49dfc044fe3442b2f7ebd036863043f19",
    "workflow-0.8.5": "b856f66222338d4d73eee1b332e85bd980e6c29338711efece864eb60aaedb8a",
    "workflow-0.9.0": "74f6a662a2d63faec2866fb9acb9886fdbc18c1b7572d2b73444c2631a196e53",
    "workflow-0.9.5": "54f73c188a0cfae50d7192885a6fa782d210769a9ffadba67b12d72e66bb5863",
    "workflow-0.9.9": "c06b574f09b9c8c5a25cc232501382317a14657886de6e0a41957f13c4813227"
}


def unpack(package, expected, target):
    if package.is_symlink() or not package.is_file() or package.stat().st_size > 16 * 1024**2:
        raise ValueError('missing or invalid input ' + package.name)
    data = package.read_bytes()
    if expected and sha256(data).hexdigest() != expected:
        raise ValueError('unrecognized prior release ' + package.name)
    with ZipFile(BytesIO(data)) as z:
        names = z.namelist()
        if len(set(names)) != len(names) or sum(i.file_size for i in z.infolist()) > 64 * 1024**2:
            raise ValueError('invalid service package')
        entries = [line.split('  ', 1) for line in z.read('SHA256SUMS').decode().splitlines()]
        if len(entries) + 1 != len(names) or {n for _, n in entries} != set(names) - {'SHA256SUMS'}:
            raise ValueError('invalid service inventory')
        for digest, name in entries:
            p = PurePosixPath(name)
            content = z.read(name)
            if (p.is_absolute() or '..' in p.parts or str(p) != name or '\\' in name or
                    sha256(content).hexdigest() != digest):
                raise ValueError('invalid service entry')
            dest = target / p
            dest.parent.mkdir(exist_ok=True, parents=True)
            with dest.open('xb') as f:
                f.write(content)
        (target / 'SHA256SUMS').write_bytes(z.read('SHA256SUMS'))


def unpack_gateways(out, destination, version):
    lines = (out / 'SHA256SUMS').read_text().splitlines()
    issued = dict(row.split('  ', 1)[::-1] for row in lines)
    if len(lines) != 8 or len(issued) != len(lines):
        raise ValueError('invalid bundled inventory')
    for engine in ('agy', 'codex', 'deepseek', 'gemini'):
        name = f'crush-{engine}-{version}.crush'
        archive = out / name
        if archive.is_symlink() or not archive.is_file() or archive.stat().st_size > 16 * 1024**2:
            raise ValueError('invalid native package')
        data = archive.read_bytes()
        if sha256(data).hexdigest() != issued.get(name):
            raise ValueError('incorrect native package digest')
        with ZipFile(BytesIO(data)) as z:
            if len(set(z.namelist())) != len(z.namelist()) or sum(i.file_size for i in z.infolist()) > 16 * 1024**2:
                raise ValueError('invalid native package contents')
            for entry in z.namelist():
                p = PurePosixPath(entry)
                if p.is_absolute() or '..' in p.parts or str(p) != entry or '\\' in entry:
                    raise ValueError('unsafe native package entry')
                file = destination / engine / p
                file.parent.mkdir(exist_ok=True, parents=True)
                with file.open('xb') as saved:
                    saved.write(z.read(entry))


def main():
    parser = ArgumentParser(description=__doc__)
    parser.add_argument('history', type=Path, help='directory of accepted service ZIPs')
    parser.add_argument('--only', choices=sorted(PREVIOUS), help='run a single previous package')
    args = parser.parse_args()
    node = Path(shutil.which('node')).resolve()
    version = json.loads((ROOT / 'cindy/version.json').read_text())['agents']
    with TemporaryDirectory(prefix='crush-compat-') as tmp:
        releases = Path(tmp)
        for name, digest in PREVIOUS.items():
            if args.only and name != args.only:
                continue
            unpack(args.history / f'crush-{name}.zip', digest, releases / name)
        for kind in ('runtime', 'messages', 'workflow'):
            unpack(ROOT / 'out' / f'crush-{kind}-{version}.zip', None, releases / 'candidate' / kind)
        if not args.only:
            unpack_gateways(ROOT / 'out', releases / 'candidate/gateways', version)
        args = ['bwrap', '--unshare-all', '--die-with-parent', '--new-session', '--clearenv',
                '--ro-bind', '/usr', '/usr', '--symlink', 'usr/bin', '/bin',
                '--symlink', 'usr/lib', '/lib', '--symlink', 'usr/lib64', '/lib64',
                '--proc', '/proc', '--dev', '/dev', '--tmpfs', '/tmp', '--tmpfs', '/home/test',
                '--ro-bind', str(node), '/opt/node/bin/node', '--ro-bind', tmp, '/releases',
                '--ro-bind', str(ROOT / 'tests'), '/next/tests',
                '--ro-bind', str(ROOT / 'cindy/version.json'), '/next/cindy/version.json',
                '--setenv', 'HOME', '/home/test', '--setenv', 'LANG', 'C.UTF-8',
                '--setenv', 'PATH', '/opt/node/bin:/usr/bin:/bin', '--chdir', '/next',
                '--', 'node', '--test', 'tests/recovery/compatibility.cjs']
        subprocess.run(args, check=True, timeout=360)


if __name__ == '__main__':
    main()
