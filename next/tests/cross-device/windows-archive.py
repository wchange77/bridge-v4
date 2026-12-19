"""Check a verified candidate's ZIP paths and spreadsheet worker in temporary storage."""
import argparse
import hashlib
import io
import os
from pathlib import Path, PureWindowsPath
import shutil
import subprocess
import sys
import tempfile
import zipfile

WORKER = 'windows-spreadsheet.cjs'
LIBRARIES = tuple('resources/app.asar.unpacked/node_modules/' + lib + '/' for lib in ('exceljs', 'jszip'))


def digest(data):
    return hashlib.sha256(data).hexdigest()


def fixture(source, target):
    # Use stable ZIP metadata, retain directories, and never transport desktop
    # executables, configuration, or any files outside the two library trees.
    with zipfile.ZipFile(source) as src, zipfile.ZipFile(target, 'x') as dst:
        if WORKER in src.namelist():
            raise ValueError('Unexpected test worker in desktop archive')
        for name in src.namelist():
            entry = zipfile.ZipInfo(name)
            entry.create_system = 3
            entry.external_attr = (0o40755 << 16) | 0x10 if entry.is_dir() else 0o100644 << 16
            content = src.read(name) if name.startswith(LIBRARIES) else b''
            dst.writestr(entry, content, compress_type=zipfile.ZIP_DEFLATED if content else zipfile.ZIP_STORED)
        worker = zipfile.ZipInfo(WORKER)
        worker.create_system = 3
        dst.writestr(worker, Path(__file__).with_name(WORKER).read_bytes(), compress_type=zipfile.ZIP_DEFLATED)


def prepare(target):
    root = Path(__file__).resolve().parents[2]
    source = root / '.work/ship/crush-1.0.0-windows-x64-unsigned.zip'
    subprocess.run([sys.executable, '-B', str(root / 'cindy/archive_shell.py'), 'win', '--check'], check=True)
    fixture(source, target)
    print('Windows QA ZIP SHA256', digest(target.read_bytes()))


def check(data, expected, node):
    if os.name != 'nt' or len(data) > 8_000_000 or digest(data) != expected:
        raise ValueError('Expected a verified Windows QA artifact on Windows')
    binary = Path(node).resolve(strict=True)
    if not binary.is_file():
        raise ValueError('Expected an installed Node executable')
    with tempfile.TemporaryDirectory(prefix='cw-') as folder, zipfile.ZipFile(io.BytesIO(data)) as archive:
        root = Path(folder).resolve()
        files = archive.infolist()
        if (sum(entry.file_size for entry in files) > 20_000_000 or len(files) > 12000
                or len({e.filename.casefold() for e in files}) != len(files) or WORKER not in archive.namelist()):
            raise ValueError('Unexpected QA payload')
        for entry in files:
            name = entry.filename
            path = PureWindowsPath(name)
            if (path.anchor or '..' in path.parts or ':' in name or '\\' in name
                    or (entry.file_size and name != WORKER and not name.startswith(LIBRARIES))):
                raise ValueError('Unexpected QA member')
        dest = root / 'crush · 舰桥'
        fixture = root / 'fixture.zip'
        fixture.write_bytes(data)
        env = {key: os.environ[key] for key in ('SystemRoot','WINDIR','SystemDrive','ComSpec','PATHEXT',
               'OS','PROCESSOR_ARCHITECTURE') if key in os.environ}
        system = Path(env['SystemRoot']) / 'System32'
        for key in ('HOME','USERPROFILE','TEMP','TMP','TMPDIR','APPDATA','LOCALAPPDATA'):
            env[key] = str(root)
        env.update(PATH=os.pathsep.join([str(binary.parent), str(system)]),
                   CRUSH_QA_ZIP=str(fixture), CRUSH_QA_ROOT=str(dest))
        script = """$ErrorActionPreference = 'Stop'
try {
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    [System.IO.Compression.ZipFile]::ExtractToDirectory($env:CRUSH_QA_ZIP, $env:CRUSH_QA_ROOT)
} catch {
    Write-Output $_.Exception.GetBaseException().GetType().Name
    exit 1
}"""
        cmd = [str(system / 'WindowsPowerShell/v1.0/powershell.exe'), '-NoLogo', '-NonInteractive', '-NoProfile',
               '-Command', script]
        result = subprocess.run(cmd, env=env, cwd=root, capture_output=True, stdin=subprocess.DEVNULL, timeout=150)
        if result.returncode:
            label = result.stdout.decode('ascii', errors='ignore').strip()
            raise RuntimeError(label if label.isidentifier() else 'ZIP extraction failed')
        libraries = 0
        for entry in files:
            file = dest / entry.filename
            if entry.is_dir():
                if not file.is_dir():
                    raise ValueError('Missing directory')
            elif not file.is_file() or file.read_bytes() != archive.read(entry):
                raise ValueError('Unexpected extracted contents')
            elif entry.filename.startswith(LIBRARIES):
                libraries += 1
        result = subprocess.run([str(binary), str(dest / WORKER), str(dest)], cwd=dest, env=env,
                                capture_output=True, stdin=subprocess.DEVNULL, timeout=45)
        marker = result.stdout.decode('ascii', errors='ignore').strip()
        if result.returncode or not marker.startswith('SPREADSHEET_OK win32 x64 '):
            raise RuntimeError('Workbook round trip failed')
        lengths = [len(e.filename.rstrip('/').encode('utf-16-le')) // 2 for e in files]
        print('WINDOWS_ARCHIVE_OK', len(files) - 1, 'paths', max(lengths), 'longest', libraries, 'spreadsheet files',
              marker, flush=True)


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    task = parser.add_mutually_exclusive_group(required=True)
    task.add_argument('--prepare', type=Path, metavar='NEW_ZIP')
    task.add_argument('--check', type=Path, metavar='FIXTURE_ZIP')
    parser.add_argument('--sha256', help='Digest provided by the trusted build host')
    parser.add_argument('--node', default=shutil.which('node'))
    options = parser.parse_args()
    if options.prepare:
        prepare(options.prepare)
    else:
        if not options.sha256 or not options.node or options.check.stat().st_size > 8_000_000:
            parser.error('Expected a test fixture, its SHA-256 and a Node executable')
        check(options.check.read_bytes(), options.sha256, options.node)
