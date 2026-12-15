"""Assemble the Net Kit plugin from the checked adapter and pinned public core."""
from pathlib import Path, PurePosixPath
import os
import json
import re
import subprocess
import sys

HERE = Path(__file__).resolve().parent
NEXT = HERE.parents[1]
sys.path.insert(0, str(NEXT / 'catalog'))
from crush_catalog import git, pack_files

REV = '56dc5cbef20f6d28c8a9846881df0dc3e7532a39'
PUBLIC = 'https://github.com/wchange77/workstation-net-kit'
ADAPTER = (
    'README.md', 'README.zh-CN.md', 'THIRD-PARTY-LICENSES.txt', 'assets/icon.png',
    'ghost.json', 'locales/en.json', 'locales/zh-CN.json', 'main.js',
    'manual/net-kit-guide/MANUAL.md', 'node/worker.cjs', 'panel.css', 'panel.js',
    'settings.css', 'settings.html', 'settings.js', 'skills/crush-net-kit/SKILL.md',
    'ui/statusbar.html',
)

def pinned_source(source=None):
    if source:
        repo = Path(source).resolve(strict=True)
    else:
        repo = NEXT / '.work' / 'net-kit-source.git'
        if not repo.exists():
            repo.parent.mkdir(parents=True, exist_ok=True)
            subprocess.run(['git', 'init', '--quiet', '--bare', str(repo)], check=True)
        if repo.is_symlink() or not (repo / 'objects').is_dir():
            raise ValueError('Unexpected Net Kit source directory')
        check = subprocess.run(['git','-C',str(repo),'cat-file','-e',REV+'^{commit}'],capture_output=True)
        if check.returncode:
            subprocess.run(['git','-C',str(repo),'fetch','--quiet','--no-tags','--depth=1',PUBLIC+'.git',REV],
                check=True,timeout=180,env={**os.environ,'GIT_TERMINAL_PROMPT':'0'})
    if git(repo, 'rev-parse', '--verify', REV+'^{commit}').decode().strip()!=REV:
        raise ValueError('Unexpected core revision')
    return repo

def guides(repo):
    # These are docs from the same pinned public revision as the runtime. Keep
    # generated manuals out of source control and the user's home directory.
    catalog={'skills':[],'docs':[]}
    docs={}
    for key,rel in [
        ('skills/machine-net-setup','skills/machine-net-setup/SKILL.md'),
        ('skills/machine-net-troubleshoot','skills/machine-net-troubleshoot/SKILL.md'),
        ('skills/mesh-add-machine','skills/mesh-add-machine/SKILL.md'),
        ('docs/pitfalls','docs/PITFALLS.md'),
        ('docs/privacy-checklist','docs/PRIVACY_CHECKLIST.md'),
        ('docs/devices-zh','docs/DEVICES.zh-CN.md'),
    ]:
        raw=git(repo,'show',REV+':'+rel).decode('utf-8').replace('\r\n','\n')
        description=''
        if raw.startswith('---\n') and '\n---\n' in raw[4:]:
            meta,raw=raw[4:].split('\n---\n',1)
            raw=raw.lstrip('\n')
            match=re.search(r'^description:\s*([^\n]+)',meta,re.MULTILINE)
            if match:description=match.group(1).strip().strip('"\'')
        text=re.sub(r'\bcindy\b','crush',re.sub(r'\bCindy\b','Crush',raw))
        if not description:
            description=next((s.strip()[:140] for s in text.splitlines() if s.strip() and
                not s.strip().startswith(('#','>','|','```'))),key)
        description=' '.join(description.split())
        docs[key]={'description':description,'content':text}
        catalog[key.split('/')[0]].append({'name':key.split('/')[-1],'path':key,'description':description})
    result={'schema':1,'upstream':{'repo':'wchange77/workstation-net-kit','tag':'v0.7.0','sha':REV[:7],
            'syncedAt':'2026-12-15T01:30:00Z'},'catalog':catalog,'docs':docs}
    return (json.dumps(result,ensure_ascii=False,indent=2)+'\n').encode('utf8')


def panel_assets(repo):
    files={}
    paths=['ui','widgets/ward-actions.png']
    for row in git(repo,'ls-tree','-rz',REV,'--',*paths).split(b'\0'):
        if not row:continue
        meta,raw=row.split(b'\t',1)
        mode,kind,oid=meta.split()
        rel=raw.decode('utf8')
        if (mode not in (b'100644',b'100755') or kind!=b'blob'
                or not re.fullmatch(r'(ui/[a-z0-9_-]+\.(?:js|html|css|webp|svg|k2d)|widgets/ward-actions\.png)',rel)):
            raise ValueError('Unexpected workbench asset')
        blob=git(repo,'cat-file','blob',oid.decode('ascii'))
        if rel.endswith(('.html','.js','.css')):
            text=blob.decode('utf8').replace('\r\n','\n')
            text=re.sub(r'"/(?=[a-z0-9-]+\.(?:js|css|webp|svg|k2d|png)")','"/ui/',text)
            text=text.replace('Cindy','Crush')
            if rel=='ui/index.html':
                rel='panel.html'
                text=text.replace('<title>巡线台 · workstation-net-kit</title>','<title>crush · 网络巡线</title>')
                for key,label in [('Network Ward Mini-Widget','网络巡线'),('Widget actions','巡线台操作'),
                                  ('Switch language','切换语言'),('Refresh','刷新'),('Views','工作区'),
                                  ('Setup progress','配置进度'),('Standalone','仅本机')]:
                    text=text.replace('"'+key+'"','"'+label+'"')
                text=text.replace('</head>','  <link rel="stylesheet" href="/panel.css" />\n</head>')
                text=text.replace('</body>','  <script src="/panel.js"></script>\n</body>')
                text=text.replace('JavaScript disabled. Run <code>wnk verify --pretty</code> in terminal.',
                                  '脚本未启用，请重新打开网络巡线。')
                text=text.replace('>EN</button>','>语言</button>')
                text=text.replace('<section id="looks"', '''<section id="crush-guide" aria-label="操作提示">
          <div class="guide-copy"><strong id="guide-name"></strong><span id="guide-hint"></span></div>
          <button type="button" id="guide-next">下一步</button>
        </section>
        <section id="looks"''')
            if rel=='ui/app.js':
                text=text.replace('lang === "zh" ? "EN" : "中文"', 'lang === "zh" ? "语言" : "中文"')
            blob=text.encode('utf8')
        if rel.startswith('widgets/'):rel='ui/ward-actions.png'
        files[rel]=blob
    if not {'panel.html','ui/app.js','ui/ward-agent.js','ui/rowan.k2d','ui/ward-actions.png'}<=files.keys():
        raise ValueError('Missing workbench assets')
    return files


def assemble(source=None):
    root = HERE / 'src'
    files = {}
    for name in ADAPTER:
        f = root / name
        if f.resolve()!=f or not f.is_file() or f.stat().st_size>1024*1024:
            raise ValueError('Invalid adapter input '+name)
        content=f.read_bytes()
        files[name]=content if name.endswith('.png') else content.replace(b'\r\n', b'\n')
    repo=pinned_source(source)
    files.update(panel_assets(repo))
    files['bundle.json']=guides(repo)
    for row in git(repo,'ls-tree','-rz',REV,'--','LICENSE','bin','templates').split(b'\0'):
        if not row:continue
        meta,raw=row.split(b'\t',1)
        mode,kind,oid=meta.split()
        path=PurePosixPath(raw.decode('utf8'))
        if (str(path) not in ('LICENSE','templates/machine.example.json') and not path.match('bin/wnk-*.py')):
            continue
        if mode not in (b'100644',b'100755') or kind!=b'blob' or '..' in path.parts:
            raise ValueError('Unexpected core source')
        content=git(repo,'cat-file','blob',oid.decode('ascii'))
        if str(path)=='bin/wnk-render.py':
            # The embedded core never supplies example node passwords. Keep
            # only the upstream sample topology for offline previews.
            lines=content.splitlines(keepends=True)
            retained=[line for line in lines if not (b'REPLACE_WITH_' in line and b'password' in line)]
            if len(lines)-len(retained)!=3:raise ValueError('Net Kit sample layout changed')
            content=b''.join(retained)
        if len(content)>1024*1024: raise ValueError('Unexpected source size')
        files['runtime/'+str(path)]=content
    files['runtime/SOURCE']=(PUBLIC+'\n'+REV+'\n').encode()
    if not {'runtime/LICENSE','runtime/bin/wnk-cli.py','runtime/bin/wnk-env.py','runtime/bin/wnk-verify.py'} <= files.keys():
        raise ValueError('Missing embedded Net Kit component')
    return pack_files(files,'crush-net-kit')

if __name__=='__main__':
    import argparse
    parser=argparse.ArgumentParser()
    parser.add_argument('--source',type=Path)
    parser.add_argument('--out',type=Path,required=True)
    args=parser.parse_args()
    metadata,payload=assemble(args.source)
    args.out.write_bytes(payload)
    print(metadata['digest'])
