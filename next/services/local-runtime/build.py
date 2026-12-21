"""Assemble the local runtime, vessel client and optional messages, control and workflow services."""
from pathlib import Path
from zipfile import ZipFile, ZipInfo, ZIP_DEFLATED
import hashlib
import json
import sys

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / 'plugins/agents'))
from package_layout import ADAPTERS, payload

OUT = ROOT/'out'
SOURCES = (
    'adapters/index.cjs', 'packages/protocol/index.cjs', 'packages/session-core/index.cjs',
    'packages/session-core/identity.cjs', 'packages/session-core/ledger.cjs', 'packages/permissions/index.cjs',
    'packages/plugin-sdk/index.cjs', 'packages/plugin-sdk/extensions.mjs', 'packages/agent-core/index.cjs',
    'packages/agent-core/peer.cjs', 'packages/agent-core/capabilities.cjs',
    'services/local-runtime/runtime.cjs','services/local-runtime/cli.cjs',
    'services/local-runtime/server.cjs',
)
NATIVE = ('worker.cjs','native.cjs','engine.cjs','discovery.cjs','adapter.json','spec.json','resolve.cjs',
          'packages/protocol/index.cjs','packages/agent-core/capabilities.cjs')


def digest(data):
    return hashlib.sha256(data).hexdigest()


def local(file):
    src=ROOT/file
    if src.resolve()!=src or not src.is_file() or src.stat().st_size>1024*1024:
        raise ValueError('Unexpected runtime source')
    return src.read_text(encoding='utf8').encode('utf8')


def render(data):
    return (json.dumps(data,ensure_ascii=False,indent=2,sort_keys=True)+'\n').encode('utf8')


def assemble():
    version=json.loads(local('cindy/version.json'))['agents']
    if not all(part.isdecimal() for part in version.split('.')):
        raise ValueError('Invalid runtime version')
    rows=[line.split() for line in (OUT/'SHA256SUMS').read_text().splitlines()]
    issued={name:sha for sha,name in rows}
    if len(issued)!=len(rows):
        raise ValueError('Duplicate package release')
    files={file:local(file) for file in SOURCES}
    files['README.md']=local('docs/runtime/README.md')
    catalog=[]
    approved={}
    files['adapters/resolve.cjs']=local('plugins/agents/src/resolve.cjs')
    for folder,meta in ADAPTERS.items():
        source=meta['source']
        name=folder.replace('bridge-','crush-',1)+'-'+version+'.crush'
        package=OUT/name
        if package.resolve()!=package or digest(package.read_bytes())!=issued.get(name):
            raise ValueError('Native package digest mismatch')
        with ZipFile(package) as archive:
            expected={'ghost.json','main.js',*payload(folder)}
            if (set(archive.namelist())!=expected or len(archive.namelist())!=len(expected) or
                    any(x.file_size>1024*1024 for x in archive.infolist()) or archive.testzip()):
                raise ValueError('Unexpected native package contents')
            descriptor=json.loads(archive.read('node/adapter.json'))
            manifest=json.loads(archive.read('ghost.json'))
            if (descriptor!={**meta,'version':version} or manifest['id']!=folder or
                    manifest['version']!=version or archive.read('node/resolve.cjs')!=files['adapters/resolve.cjs']):
                raise ValueError('Native package identity mismatch')
            catalog.append(descriptor)
            approved[source]={}
            allowed={'adapter.json','resolve.cjs','claude.cjs',*(n for n in NATIVE if n.startswith('packages/'))} if source=='claude' else set(NATIVE)
            if source=='codex':
                allowed.add('packages/session-core/identity.cjs')
            for rel in sorted(allowed):
                if 'node/'+rel not in expected:
                    if rel=='discovery.cjs' and source=='codex':
                        continue
                    raise ValueError('Missing driver dependency')
                data=archive.read('node/'+rel)
                if rel.startswith('packages/') and files[rel]!=data:
                    raise ValueError('Desktop/standalone core release mismatch')
                files['adapters/'+source+'/node/'+rel]=data
                approved[source][rel]=digest(data)
    # ZCode is currently an independent runtime adapter. No extra desktop
    # package, automatic installer, account broker or marketplace dependency.
    zcode={**json.loads(local('adapters/zcode/manifest.json')),'version':version}
    catalog.extend([zcode,json.loads(local('adapters/pi/manifest.json'))])
    approved['zcode']={}
    for rel,data in {
        'zcode.cjs':local('adapters/zcode/zcode.cjs'),
        'adapter.json':render(zcode),
        'resolve.cjs':files['adapters/resolve.cjs'],
        'packages/agent-core/capabilities.cjs':files['packages/agent-core/capabilities.cjs'],
        'packages/protocol/index.cjs':files['packages/protocol/index.cjs'],
    }.items():
        files['adapters/zcode/node/'+rel]=data
        approved['zcode'][rel]=digest(data)
    files['adapters/builtins.json']=render(dict(version=version,catalog=catalog,approved=approved))
    files['runtime.cjs']=b"'use strict';\nrequire('./services/local-runtime/cli.cjs').main();\n"
    write_bundle('runtime',version,files)
    vessel=dict(files)
    for name in ('services/vessel/cli.cjs','services/vessel/worker.cjs','services/vessel/port.cjs',
                 'plugins/vessel/bridge-vessel/node/vessel.cjs'):
        vessel[name]=local(name)
    vessel['vessel.cjs']=b"'use strict';\nrequire('./services/vessel/cli.cjs').main();\n"
    vessel['VESSEL.md']=local('docs/runtime/VESSEL.md')
    with ZipFile(OUT/('crush-vessel-'+version+'.crush')) as plugin:
        if (plugin.read('node/vessel.cjs')!=vessel['plugins/vessel/bridge-vessel/node/vessel.cjs'] or
                digest(Path(plugin.filename).read_bytes())!=issued.get(Path(plugin.filename).name)):
            raise ValueError('Vessel connector differs from the approved plugin')
    write_bundle('vessel',version,vessel)
    messages=dict(vessel)
    messages['services/workflow/project.cjs']=local('services/workflow/project.cjs')
    view='packages/plugin-sdk/shared-view.cjs'
    messages[view]=local(view)
    messages['MESSAGES.md']=local('docs/runtime/MESSAGES.md')
    for module in ('manifest.json','delivery.cjs','room.cjs','ledger.cjs','gateway.cjs','mobile.cjs',
                   'inbox.cjs','local.cjs','cli.cjs','web/index.html','web/app.js','web/app.css','web/icon.svg',
                   'web/app.webmanifest','web/sw.js'):
        name='services/messages/'+module
        messages[name]=local(name)
    icon=ROOT/'assets/crush.png'
    if icon.resolve()!=icon or not icon.is_file() or icon.stat().st_size>1024*1024:
        raise ValueError('Unexpected phone icon')
    png=icon.read_bytes()
    if digest(png)!='72664f78ce7369734ccfe053b84389dffd0bd06b45b4cff8e7928a9b838f0b46':
        raise ValueError('Phone icon differs from the reviewed desktop asset')
    messages['assets/crush.png']=png
    messages['messages.cjs']=b"'use strict';\nrequire('./services/messages/cli.cjs').main();\n"
    write_bundle('messages',version,messages)
    control=dict(vessel)
    control['CONTROL.md']=local('docs/runtime/CONTROL.md')
    for module in ('manifest.json','crypto.cjs','direct.cjs','guard.cjs','transfer.cjs',
                   'peer.cjs','station.cjs','cli.cjs'):
        name='services/control/'+module
        control[name]=local(name)
    control['control.cjs']=b"'use strict';\nrequire('./services/control/cli.cjs').main();\n"
    write_bundle('control',version,control)
    workflow=dict(vessel)
    workflow['WORKFLOW.md']=local('docs/runtime/WORKFLOW.md')
    for module in ('manifest.json','project.cjs','contract.cjs','verification.cjs','reporter.mjs','store.cjs','plan.cjs','native.cjs',
                   'remote.cjs','scheduler.cjs','commands.cjs','lead.cjs','cli.cjs'):
        name='services/workflow/'+module
        workflow[name]=local(name)
    workflow['workflow.cjs']=b"'use strict';\nrequire('./services/workflow/cli.cjs').main();\n"
    write_bundle('workflow',version,workflow)
    orca=dict(workflow)
    orca['ORCA.md']=local('docs/runtime/ORCA.md')
    for module in ('manifest.json','command.cjs','adapter.cjs','cli.cjs'):
        name='services/orca/'+module
        orca[name]=local(name)
    orca['orca.cjs']=b"'use strict';\nrequire('./services/orca/cli.cjs').main();\n"
    write_bundle('orca',version,orca)


def write_bundle(kind,version,payload):
    files=dict(payload)
    directory=OUT/(kind+'-'+version)
    if directory.resolve()!=directory:
        raise ValueError('Unexpected build target')
    files['SHA256SUMS']=''.join(digest(data)+'  '+name+'\n' for name,data in sorted(files.items())).encode()
    for name,data in files.items():
        target=directory/name
        if target.resolve()!=target:
            raise ValueError('Redirected runtime destination')
        target.parent.mkdir(exist_ok=True,parents=True)
        target.write_bytes(data)
    artifact=OUT/('crush-'+kind+'-'+version+'.zip')
    if artifact.resolve()!=artifact:
        raise ValueError('Invalid archive destination')
    with ZipFile(artifact,'w') as z:
        for name,data in sorted(files.items()):
            info=ZipInfo(name,(2026,12,16,0,0,0))
            info.create_system=3
            info.external_attr=0o100644<<16
            z.writestr(info,data,compress_type=ZIP_DEFLATED)
    with ZipFile(artifact) as z:
        if z.testzip() or {name:z.read(name) for name in z.namelist()}!=files:
            raise ValueError('Corrupt runtime archive')
    print(artifact.name,len(files),'files',digest(artifact.read_bytes()))


if __name__=='__main__':
    assemble()
