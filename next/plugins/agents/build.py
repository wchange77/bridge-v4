"""Build the independent package trees. Only named files are included."""
from pathlib import Path
import json
import sys
from zipfile import ZipFile, ZipInfo, ZIP_DEFLATED
from package_layout import ADAPTERS, check_local_modules, modules, payload

ROOT = Path(__file__).resolve().parent
VERSION = json.loads((ROOT.parents[1] / 'cindy/version.json').read_text(encoding='utf8'))['agents']
ENGINES = {folder:(meta['id'], meta['title'] + (' · 本机' if meta['id']=='codex' else ''),meta['argv'][0])
           for folder,meta in ADAPTERS.items() if meta['transport'] in ('acp','app-server')}


def render(name):
    return json.dumps(name, ensure_ascii=False, indent=2) + '\n'


def build(folder, engine=None, *, destination=ROOT, pack=False):
    node = {'entry': 'node/worker.cjs', 'protocol': 'json-rpc-stdio'}
    manifest = dict(schemaVersion=3, id=folder, minCindyVersion='0.1.174',
                    version=VERSION, entry='main.js', launch='on-demand', node=node)
    mapping = {'node/resolve.cjs': 'resolve.cjs'}
    files = {'node/adapter.json':render({**ADAPTERS[folder], 'version':VERSION})}
    for name in modules(folder):
        source = ROOT.parents[1]/'packages'/name
        if source.resolve()!=source:
            raise ValueError('Unexpected core module')
        files['node/packages/'+name] = source.read_text(encoding='utf8')
    if engine:
        key, title, arg = engine
        node['entries'] = ['node/acp.cjs']
        manifest.update(
            name='crush · ' + title,
            description='按需检测本机 '+title+'，在对应的本机配置目录中启动原生 ACP 会话。',
            harnesses=[{'id': key, 'name': title, 'entry': 'node/acp.cjs',
                        'standaloneProvider': True, 'protocol': 'acp'}])
        mapping.update({'main.js': 'main.js', 'node/worker.cjs': 'worker.cjs',
                        'node/acp.cjs':'desktop.cjs','node/native.cjs':'acp.cjs','node/engine.cjs':'engine.cjs'})
        files['node/spec.json'] = render({'id': key, 'argv': [arg], 'version': VERSION})
        if key == 'codex':
            manifest['description'] = '使用本机 Codex CLI 的登录状态、模型和原生会话。按需启动 app-server，不复制凭据。'
            mapping['node/native.cjs'] = 'codex-acp.cjs'
            mapping['node/engine.cjs'] = 'codex-engine.cjs'
        else:
            mapping['node/discovery.cjs'] = 'discovery.cjs'
    else:
        manifest.update(name='crush · Claude 本机入口',
                        description='手动检查 Cage、ReClaude、Claude 与 FFSB 的本机入口，不访问账户或启动会话。',
                        panel={'title': 'Claude 本机入口', 'html': 'panel.html', 'position': 'tab'})
        mapping.update({'main.js': 'claude-main.js', 'node/worker.cjs': 'claude-worker.cjs','node/claude.cjs':'claude.cjs'})
        for ext in ['html','css','js']:
            mapping['panel.'+ext] = 'panel.'+ext
    files.update({out: (ROOT/'src'/src).read_text(encoding='utf8') for out,src in mapping.items()})
    files['ghost.json'] = render(manifest)
    if set(files) != {'ghost.json','main.js',*payload(folder)}:
        raise ValueError('Package file list differs from allow-list')
    check_local_modules(files)
    for rel, text in files.items():
        f=destination/folder/rel
        f.parent.mkdir(exist_ok=True,parents=True)
        f.write_bytes(text.encode('utf8'))
    if pack:
        path=destination/'out'/(folder.replace('bridge-', 'crush-', 1)+'-'+manifest['version']+'.crush')
        path.parent.mkdir(exist_ok=True)
        with ZipFile(path,'w') as z:
            for rel,text in sorted(files.items()):
                info=ZipInfo(rel,(2026,12,14,0,0,0))
                info.external_attr=0o100644<<16
                z.writestr(info,text.encode('utf8'),compress_type=ZIP_DEFLATED)
    print(folder,len(files),'files')


if __name__ == '__main__':
    for folder,engine in ENGINES.items():
        build(folder,engine,pack='--pack' in sys.argv)
    build('bridge-claude',pack='--pack' in sys.argv)
