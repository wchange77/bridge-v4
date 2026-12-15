"""Build the independent package trees. Only named files are included."""
from pathlib import Path
import json
import sys
from zipfile import ZipFile, ZipInfo, ZIP_DEFLATED

ROOT = Path(__file__).resolve().parent
ENGINES = {
    'bridge-codex': ('codex', 'Codex · 本机', 'app-server'),
    'bridge-gemini': ('gemini', 'Gemini CLI', '--acp'),
    'bridge-deepseek': ('dsh', 'DeepSeek Harness', 'acp'),
    'bridge-agy': ('agy', 'Antigravity CLI', 'acp'),
}


def render(name):
    return json.dumps(name, ensure_ascii=False, indent=2) + '\n'


def build(folder, engine=None):
    node = {'entry': 'node/worker.cjs', 'protocol': 'json-rpc-stdio'}
    manifest = dict(schemaVersion=3, id=folder, minCindyVersion='0.1.174',
                    version='0.5.9', entry='main.js', launch='on-demand', node=node)
    mapping = {'node/resolve.cjs': 'resolve.cjs'}
    files = {}
    if engine:
        key, title, arg = engine
        node['entries'] = ['node/acp.cjs']
        manifest.update(
            name='crush · ' + title,
            description='按需检测本机 '+title+'，通过原生 ACP 会话接入。只支持本机默认环境。',
            harnesses=[{'id': key, 'name': title, 'entry': 'node/acp.cjs',
                        'standaloneProvider': True, 'protocol': 'acp'}])
        mapping.update({'main.js': 'main.js', 'node/worker.cjs': 'worker.cjs',
                        'node/acp.cjs': 'acp.cjs', 'node/engine.cjs': 'engine.cjs'})
        files['node/spec.json'] = render({'id': key, 'argv': [arg]})
        if key == 'codex':
            manifest['description'] = '使用本机 Codex CLI 的登录状态、模型和原生会话。按需启动 app-server，不复制凭据。'
            mapping['node/acp.cjs'] = 'codex-acp.cjs'
            mapping['node/engine.cjs'] = 'codex-engine.cjs'
        else:
            mapping['node/discovery.cjs'] = 'discovery.cjs'
    else:
        manifest.update(name='crush · Claude 本机入口',
                        description='手动检查 Cage、ReClaude、Claude 与 FFSB 的本机入口，不访问账户或启动会话。',
                        panel={'title': 'Claude 本机入口', 'html': 'panel.html', 'position': 'tab'})
        mapping.update({'main.js': 'claude-main.js', 'node/worker.cjs': 'claude-worker.cjs'})
        for ext in ['html','css','js']:
            mapping['panel.'+ext] = 'panel.'+ext
    files.update({out: (ROOT/'src'/src).read_text(encoding='utf8') for out,src in mapping.items()})
    files['ghost.json'] = render(manifest)
    for rel, text in files.items():
        f=ROOT/folder/rel
        f.parent.mkdir(exist_ok=True,parents=True)
        f.write_bytes(text.encode('utf8'))
    if '--pack' in sys.argv:
        path=ROOT/'out'/(folder.replace('bridge-', 'crush-', 1)+'-'+manifest['version']+'.crush')
        path.parent.mkdir(exist_ok=True)
        with ZipFile(path,'w') as z:
            for rel,text in sorted(files.items()):
                info=ZipInfo(rel,(2026,12,14,0,0,0))
                info.external_attr=0o100644<<16
                z.writestr(info,text.encode('utf8'),compress_type=ZIP_DEFLATED)
    print(folder,len(files),'files')


if __name__ == '__main__':
    for folder,engine in ENGINES.items():
        build(folder,engine)
    build('bridge-claude')
