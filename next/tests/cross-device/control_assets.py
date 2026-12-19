"""Package the pinned desktop PTY and an in-memory JPEG codec for the isolated matrix."""
from functools import lru_cache
import io
import subprocess
from pathlib import Path
from zipfile import ZipFile, ZipInfo, ZIP_DEFLATED

from task_matrix import ROOT, require, sha

DESKTOP = ROOT / '.work/cindy-100/node_modules'
DEPS = ROOT / '.work/build-100'
NATIVE = {
    'linux': ('linux', ['build/Release/pty.node']),
    'darwin': ('mac', ['prebuilds/darwin-arm64/pty.node', 'prebuilds/darwin-arm64/spawn-helper']),
    'win32': ('win', ['prebuilds/win32-x64/conpty.node', 'prebuilds/win32-x64/conpty_console_list.node']),
}


@lru_cache(maxsize=1)
def pty_factory():
    # Exercise the desktop lifecycle hook, including Windows worker cleanup.
    script = ("const esbuild=require('./node_modules/esbuild');"
              "const source=require('node:fs').readFileSync('apps/desktop/src/main/terminal/ptyFactory.ts','utf8');"
              "const {code}=esbuild.transformSync(source,{loader:'ts',format:'esm',target:'node22'});"
              "process.stdout.write(code);")
    return subprocess.run(['node','-e',script], cwd=DESKTOP.parent, capture_output=True,
                          check=True, timeout=30).stdout


@lru_cache(maxsize=3)
def surface(platform):
    """Do not send a whole dependency tree, an application profile, or a desktop app."""
    target, files = NATIVE[platform]
    native = DEPS / (target+'-deps') / 'app.asar.unpacked/node_modules/node-pty'
    pty = DESKTOP/'node-pty'
    entries = {('pty/'+name): native/name for name in files}
    for name in ['lib/index.js','lib/utils.js','lib/eventEmitter2.js','lib/terminal.js','lib/unixTerminal.js',
                 'lib/windowsTerminal.js','lib/windowsPtyAgent.js','lib/windowsConoutConnection.js',
                 'lib/shared/conout.js','lib/worker/conoutSocketWorker.js','lib/conpty_console_list_agent.js','LICENSE']:
        entries['pty/'+name] = pty/name
    for name in ['lib/utilsBundle.js', 'lib/utilsBundle.js.LICENSE', 'LICENSE', 'ThirdPartyNotices.txt']:
        entries['codec/'+name] = DESKTOP/'playwright-core'/name
    with io.BytesIO() as out:
        with ZipFile(out, 'w') as archive:
            archive.writestr(ZipInfo('pty/factory.mjs'), pty_factory(), compress_type=ZIP_DEFLATED, compresslevel=9)
            for key, file in sorted(entries.items()):
                require(file.is_file() and not file.is_symlink(), 'missing test surface dependency')
                info = ZipInfo(key)
                info.create_system = 3
                info.external_attr = 0o100600 << 16
                data = file.read_bytes()
                archive.writestr(info, data, compress_type=ZIP_DEFLATED, compresslevel=9)
        data = out.getvalue()
    require(len(data) <= 1_000_000, 'test surface too large')
    return data


def surface_hashes():
    return {key:sha(surface(key)) for key in NATIVE}
