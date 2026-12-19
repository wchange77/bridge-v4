"""Validate source evidence and the device test plan without touching a live profile."""
import argparse
import csv
import hashlib
import itertools
import subprocess
import sys
import json
import io
import re
from collections import Counter
from pathlib import Path
from zipfile import ZipFile, BadZipFile

ROOT = Path(__file__).resolve().parents[1]
REPORTS = ROOT / 'reports'
SRC = ROOT / '.work/cindy-100/apps/desktop/src'
DEVICES = ('Ubuntu', 'macOS', 'Windows 台式机', 'Windows 笔记本')
PATHS = ('LAN', 'Tailscale')
ACTIONS = ('任务协作', '远程终端', '整屏控制')
STATES = ('正常', '断网', '重新连接', '撤权')
EXPECTED = {
    '任务协作': ('单次受理并返回执行编号', '本机保留运行记录', '按原编号查询并去重', '拒绝新指令和读取'),
    '远程终端': ('已授权终端回显', '停止写入并标出离线', '校验身份并重连原终端', '拒绝输入和重新附着'),
    '整屏控制': ('双方授权并确认画面与输入', '冻结画面时立即停发输入', '新画面与授权均有效才恢复输入', '停止输入和画面传输'),
}
BASELINE = ((222, 16, 61), (232, 16, 51), (222, 15, 62), (222, 15, 62))
ADDED_065 = frozenset({'providers.modelReasoning', 'remoteControl.aiVirtualDisplay',
                       'settings.appearance.limitedAppearance.label', 'settings.collaboration.remoteWorkerModel'})
SETTING_COUNT = 299 + len(ADDED_065)
CONTEXT_UI = frozenset({
    'settings.about.logsDirLabel', 'providers.modelEngines', 'providers.modelContextLimit', 'providers.modelPricing',
    'appearance.chatWidth', 'appearance.playlistOrder', 'appearance.playlistTrigger', 'appearance.playlistMinutes',
})
PLUGIN_UI = frozenset({'imBot.plugins', 'mcp.duplicates'})
STAGES = ('可定位', '仅搜索命中', '未显示')
LOCAL_STAGES = ('控件可见', '标签可见', '仅搜索命中', '未显示')
EXTRA_UI = 'Ubuntu 隔离应用补核。'
SUPPLEMENTAL_NOTES = {
    '0.6.5': '2026-12-16-settings-065.tsv',
    '0.7.0': '2026-12-16-settings-070.tsv',
    '0.7.5': '2026-12-16-settings-075.tsv',
    '0.8.0': '2026-12-16-settings-080.tsv',
    '0.8.5': '2026-12-17-settings-085.tsv',
    '0.9.0': '2026-12-17-settings-090.tsv',
    '0.9.5': '2026-12-17-settings-095.tsv',
    '0.9.9': '2026-12-17-settings-099.tsv',
    '1.0.0': '2026-12-18-settings-100.tsv',
    '1.0.2': '2026-12-19-settings-102.tsv',
}


def release():
    return json.loads((ROOT / 'cindy/version.json').read_text(encoding='utf8'))['desktop']


def service_release():
    """Use the independent runtime bundle version from services/local-runtime/build.py."""
    version = json.loads((ROOT / 'cindy/version.json').read_text(encoding='utf8')).get('agents')
    if not isinstance(version, str) or not re.fullmatch(r'[0-9]+\.[0-9]+\.[0-9]+', version):
        raise ValueError('Missing or invalid service version')
    return version


def rows(name):
    with (REPORTS / name).open(encoding='utf8', newline='') as stream:
        return list(csv.DictReader(stream, delimiter='\t'))


def build_digest(data):
    digest = data.get('artifact')
    if not isinstance(digest, str) or not re.fullmatch(r'[a-f0-9]{64}', digest):
        raise ValueError('Missing or invalid app.asar digest')
    return digest


def record_lookup(path, context=None, plugins=None):
    data = json.loads(path.read_text(encoding='utf8'))
    version = release()
    if not re.fullmatch(r'\d+\.\d+\.\d+', version) or data.get('version') != version:
        raise ValueError('Expected a lookup from the current desktop build')
    table = rows('feature-check.tsv')
    lookup = {row['id']:row['state'] for row in data['rows']}
    if (len(data['rows']) != SETTING_COUNT or set(lookup) != {row['稳定标识'] for row in table} or
            not set(lookup.values()) <= set(LOCAL_STAGES) or Counter(lookup.values()) != data['counts']):
        raise ValueError('Incomplete or inconsistent lookup')
    column = version + ' Ubuntu 入口'
    artifact = build_digest(data)
    if plugins is not None and context is None:
        raise ValueError('Missing settings-context results')
    if context is None and any(row['本次验证范围'].startswith(EXTRA_UI) for row in table):
        raise ValueError('Refusing to discard prior conditional evidence with an incomplete run')
    for row in table:
        result = lookup[row['稳定标识']]
        row[column] = result
        row['当前证据'] = 'L3' if result == '控件可见' else 'L1'
        row['本次验证范围'] = ('Ubuntu 隔离应用点击到目标控件，未验证实际业务' if result == '控件可见'
                           else '已核对源码声明，未确认目标控件')
    # Check the new observations before writing anything. A different set of
    # search results may invalidate the supplemental conditions from this build.
    if context is not None:
        if plugins is None:
            raise ValueError('Missing settings-plugins results')
        notes = verify_context(context, table, plugins, artifact)
        for row in table:
            note = notes.get(row['稳定标识'])
            if not note:
                continue
            if note['补核方式'] == '实包':
                row['当前证据'] = 'L3'
                row['本次验证范围'] = EXTRA_UI + note['条件及验证范围']
            else:
                row['本次验证范围'] = '仅核对源码。' + note['条件及验证范围']
    # Recheck the complete candidate in memory. The saved evidence may refer
    # to an earlier set of conditional runs, while the notes describe this one.
    verify_declarations(table)
    verify_evidence(table)
    target = REPORTS / 'feature-check.tsv'
    out = io.StringIO(newline='')
    writer = csv.DictWriter(out,fieldnames=list(table[0]),delimiter='\t',lineterminator='\n')
    writer.writeheader()
    writer.writerows(table)
    encoded = out.getvalue().encode('utf8')
    if encoded != target.read_bytes():
        target.write_bytes(encoded)


def verify_evidence(table):
    columns = [k for k in table[0] if k.endswith(' Ubuntu 入口')]
    latest = columns[-1] if columns else None
    extra = {r['稳定标识']: r for r in table if r['本次验证范围'].startswith(EXTRA_UI)}
    if extra:
        version = latest.removesuffix(' Ubuntu 入口') if latest else None
        if version not in SUPPLEMENTAL_NOTES:
            raise ValueError('Supplemental observations cannot be reused for another version')
        notes = {n['稳定标识']: n for n in rows(SUPPLEMENTAL_NOTES[version]) if n['补核方式'] == '实包'}
        if notes.keys() != (CONTEXT_UI | PLUGIN_UI) or notes.keys() != extra.keys():
            raise ValueError('Missing or unsupported supplemental UI evidence')
        for key, row in extra.items():
            if (row[latest] != notes[key]['默认搜索'] or
                    row['本次验证范围'] != EXTRA_UI + notes[key]['条件及验证范围']):
                raise ValueError('Mismatched supplemental evidence')
    for row in table:
        verified = row['稳定标识'] in extra or (latest and row[latest] == '控件可见')
        if row['当前证据'] != ('L3' if verified else 'L1'):
            raise ValueError('Evidence level does not match the observed setting')


def verify_declarations(table):
    assert len(table) == len({r['稳定标识'] for r in table}) == SETTING_COUNT
    assert {r['稳定标识'] for r in table if r['原核对范围'] == '0.6.5 新增'} == ADDED_065
    settings = SRC / 'renderer/components/settings'
    files = {p.relative_to(settings).as_posix(): p.read_text(encoding='utf8').splitlines()
             for p in settings.rglob('*.settings-search.ts')}
    shortcuts = (SRC / 'shared/appShortcuts.ts').read_text(encoding='utf8')
    definitions = shortcuts.split('export const APP_SHORTCUT_DEFINITIONS:')[1].split('\n];')[0]
    ids = {key for key, body in re.findall(r"^    id: '([^']+)',(.*?)^  \},", definitions, re.S | re.M)
           if 'hiddenInSettings: true' not in body}
    dynamic = set()
    for row in table:
        source, number = row['声明位置'].rsplit(' L', 1)
        start = int(number) - 1
        lines = files[source]
        key, target = row['稳定标识'], row['目标控件']
        columns = [k for k in row if k.endswith(' Ubuntu 入口')]
        assert all(row[k] == '版本未提供' if key in ADDED_065 and k.startswith(('0.5.11 ', '0.6.0 '))
                   else row[k] in LOCAL_STAGES for k in columns)
        assert key and target
        if source == 'KeyboardShortcutsSection.settings-search.ts' and 'definition.labelKey' in lines[start]:
            assert key.startswith('shortcuts.') and target == 'settings-shortcut-' + key[10:]
            assert "id: 'shortcuts.' + definition.id" in '\n'.join(lines[start-6:start])
            dynamic.add(key[10:])
        else:
            block = '\n'.join(lines[start:start + 16]).split('\n  },')[0]
            for prop, value in [('id', key), ('targetId', target)]:
                assert re.search(r"\b" + prop + r":\s*['\"]" + re.escape(value) + "['\"]", block), (source, start+1, prop, value)
    assert dynamic == ids and len(ids) == 49
    for device, totals in zip(DEVICES, BASELINE):
        assert all(r['0.5.9 ' + device] == '版本未提供' for r in table if r['稳定标识'] in ADDED_065)
        measured = Counter(r['0.5.9 ' + device] for r in table if r['稳定标识'] not in ADDED_065)
        assert measured == Counter(dict(zip(STAGES, totals))), device
    return columns


def verify_features():
    table = rows('feature-check.tsv')
    columns = verify_declarations(table)
    verify_evidence(table)
    print(f'{SETTING_COUNT} declarations verified, including 49 shortcuts and 1196 historical search observations')
    for key in columns:
        print(key,dict(Counter(row[key] for row in table)))


def verify_plugin_controls(path, artifact):
    data = json.loads(path.read_text(encoding='utf8'))
    if data.get('version') != release() or build_digest(data) != artifact:
        raise ValueError('Plugin checks must use the same application build')
    if (len(data['rows']) != len(PLUGIN_UI) or set(data['rows']) != PLUGIN_UI or
            data.get('im') != ['approved', 'opened', 'disabled', 'enabled', 'uninstalled'] or
            data.get('mcp') != ['endpoint', 'cindy', 'claude', 'both', 'reset', 'removed'] or
            data.get('preserved') is not True):
        raise ValueError('Incomplete plugin checks')


def verify_context(path, table=None, plugins=None, artifact=None):
    version = release()
    if version not in SUPPLEMENTAL_NOTES:
        raise ValueError('No supplemental settings checks for this version')
    data = json.loads(path.read_text(encoding='utf8'))
    if data.get('version') != version:
        raise ValueError('Expected supplemental checks from the same desktop version')
    observed_artifact = build_digest(data)
    if artifact is not None and observed_artifact != artifact:
        raise ValueError('Conditional checks must use the same application build')
    column = version + ' Ubuntu 入口'
    if table is None:
        table = rows('feature-check.tsv')
    indirect = {r['稳定标识']: r for r in table if r[column] in ('仅搜索命中', '标签可见')}
    notes = rows(SUPPLEMENTAL_NOTES[version])
    if len(indirect) != 19 or len(notes) != 19 or {n['稳定标识'] for n in notes} != set(indirect):
        raise ValueError('Supplemental observations do not cover the current indirect settings')
    settings = SRC / 'renderer/components/settings'
    for note in notes:
        original = indirect[note['稳定标识']]
        if ((note['功能'], note['默认搜索']) != (original['功能'], original[column]) or
                note['补核方式'] not in ('实包', '源码') or not note['条件及验证范围'].strip()):
            raise ValueError('Unexpected supplemental setting')
        name, number = note['界面源码'].rsplit(':', 1)
        assert re.fullmatch(r'[A-Za-z]+\.tsx', name) and int(number) > 0
        assert (settings / name).read_text(encoding='utf8').splitlines()[int(number)-1].strip()
    observed = {n['稳定标识'] for n in notes if n['补核方式'] == '实包'}
    if (observed != CONTEXT_UI | PLUGIN_UI or len(data['rows']) != len(CONTEXT_UI) or
            set(data['rows']) != CONTEXT_UI):
        raise ValueError('Incomplete supplemental UI results')
    before, after = data['width']
    if (any(type(v) is not int or not 0 < v <= 100 for v in (before, after)) or before == after or
            data['entries'] != 2 or data['automatic'] is not True or data['restart'] is not True):
        raise ValueError('Incomplete appearance test')
    if plugins is not None:
        verify_plugin_controls(plugins, observed_artifact)
    verified = len(CONTEXT_UI) + (len(PLUGIN_UI) if plugins is not None else 0)
    print(f'{verified} conditional UI checks on build {observed_artifact[:12]}')
    return {n['稳定标识']: n for n in notes}


def cases():
    for (origin, target), route, action, state in itertools.product(
            itertools.permutations(DEVICES, 2), PATHS, ACTIONS, STATES):
        yield origin, target, route, action, state, EXPECTED[action][STATES.index(state)]


PREVIOUS_TASK_REPORT = '2026-12-18-crush-100-matrix.tsv'
PREVIOUS_PARTITION_REPORT = '2026-12-18-crush-100-partitions.tsv'
PREVIOUS_CONTROL_REPORT = '2026-12-18-crush-100-control.tsv'
TASK_REPORT = '2026-12-19-crush-102-matrix.tsv'
PARTITION_REPORT = '2026-12-19-crush-102-partitions.tsv'
MESSAGE_REPORT = '2026-12-19-crush-102-messages.tsv'
CONTROL_REPORT = '2026-12-19-crush-102-control.tsv'
WORKFLOW_REPORT = '2026-12-19-crush-102-workflow.tsv'
WORKFLOW_HEADER = ('调度端','执行端','路径','调度端 Node','执行端 Node','首轮职责','一致提交',
                   '只读调用','会话独立','并行汇合','断线完成','按原号追回','撤权阻止执行','首轮投递失联查回',
                   '实测回执数','整组耗时 ms','工作流包 SHA256','舰艇 SHA256','执行夹具 SHA256','模拟 CLI SHA256',
                   '调度脚本 SHA256','引导脚本 SHA256','通信依赖 SHA256','本地夹具依赖 SHA256')
# A deterministic, single-file public repository shared by the four peers.
WORKFLOW_HEAD = '142a3b0a6925837cf38c0637bd0b367cb819f6ed'
CONTROL_HEADER = ('发起端','执行端','路径','业务','发起端 Node','执行端 Node','传输','介质',
                  '双方确认','呈现核对','输入回显','冻结释放','批准文件字节','断网拒绝','新密钥配对',
                  '原会话','旧画面拒绝','重连回显','撤权拒绝','拒绝重新附着','耗时 ms',
                  '远控包 SHA256','舰艇 SHA256','夹具 SHA256','调度脚本 SHA256','客户端脚本 SHA256',
                  '调度依赖 SHA256','本地夹具 SHA256','介质脚本 SHA256','发起端介质 SHA256','执行端介质 SHA256')
MESSAGE_HEADER = ('发起端','执行端','路径','发起端 Node','执行端 Node','原生调用','会话接续','重复去重',
                  '状态限读','断网本机完成','重连追回','增量同步','IM 隔离','原渠道回执','撤销手机',
                  '撤权拒读写','撤权拦截排队','耗时 ms','消息包 SHA256','舰艇 SHA256','夹具 SHA256',
                  '模拟 CLI SHA256','调度脚本 SHA256','客户端脚本 SHA256','调度依赖 SHA256')
MESSAGE_COUNTS = ('3','2','7','1','1','1','1','1','1','1','3','2')
PARTITION_HEADER = ('发起端','执行端','心跳过期复核 ms','离线提交拒绝码','原编号追回','重投去重','路径',
                    '客户端 SHA256','服务端 SHA256','断线脚本 SHA256')
TASK_HEADER = ('发起端','执行端','路径','发起端 Node','执行端 Node','原生调用','重复去重','断网本机完成',
               '重连追回','撤权拒读写','撤权阻止排队','耗时 ms','客户端 SHA256','服务端 SHA256',
               '夹具 SHA256','模拟 CLI SHA256','调度脚本 SHA256','临时客户端脚本 SHA256')


def read_paths(path, header, counts, expected_hashes, report_name):
    duration = header.index('整组耗时 ms') if callable(counts) else 5 + len(counts)
    if path.stat().st_size > 32768:
        raise ValueError('Unexpected task evidence size')
    raw = path.read_bytes()
    table = list(csv.reader(io.StringIO(raw.decode('utf8')), delimiter='\t'))
    if len(table) != 25 or tuple(table[0]) != header:
        raise ValueError('Expected the exact header and 24 directed task paths')
    required = {(*pair, network) for pair in itertools.permutations(DEVICES, 2) for network in PATHS}
    links, versions = {}, {}
    for number, row in enumerate(table[1:], 2):
        key = tuple(row[:3])
        if len(row) != len(header) or key not in required or key in links:
            raise ValueError('Unexpected or repeated directed path')
        for device, node in zip(row[:2], row[3:5]):
            if (not re.fullmatch(r'[1-9][0-9]?\.[0-9]{1,3}\.[0-9]{1,3}', node)
                    or tuple(map(int, node.split('.'))) < (22, 13, 0)
                    or versions.setdefault(device, node) != node):
                raise ValueError('Invalid or inconsistent Node version')
        required_counts = counts(key, row[duration]) if callable(counts) else counts
        if tuple(row[5:duration]) != required_counts or not re.fullmatch('[1-9][0-9]{0,6}', row[duration]):
            raise ValueError('Task states have not all passed')
        hashes = tuple(row[duration+1:])
        if not all(re.fullmatch(r'[0-9a-f]{64}', item) for item in hashes):
            raise ValueError('Invalid task evidence digest')
        if expected_hashes is None:
            expected_hashes = hashes
        if hashes != expected_hashes:
            raise ValueError('Mixed or stale vessel builds')
        links[key] = f'{report_name} L{number}。实机加密隧道，模拟 Codex，停测服模拟断网。'
    # Reject hidden extra lines or control data before copying a report.
    if raw != ''.join('\t'.join(r) + '\n' for r in table).encode('utf8'):
        raise ValueError('Noncanonical task evidence')
    return links, raw


def read_tasks(path, expected_hashes=None, report_name=TASK_REPORT):
    return read_paths(path, TASK_HEADER, ('2','2','1','1','2','1'), expected_hashes, report_name)


def read_messages(path, expected_hashes=None):
    return read_paths(path, MESSAGE_HEADER, MESSAGE_COUNTS, expected_hashes, MESSAGE_REPORT)[1]


def read_workflows(path, expected_hashes=None):
    durations = {}

    def group(key, elapsed):
        source, target, network = key
        if durations.setdefault((source, network), elapsed) != elapsed:
            raise ValueError('A parallel group must have one measured duration')
        primary = DEVICES[(DEVICES.index(source)+1) % len(DEVICES)] == target
        return ('执行' if primary else '验证', WORKFLOW_HEAD, '2', '1', '1', '1', '1', '1', str(int(primary)), '1' if primary else '2')

    return read_paths(path, WORKFLOW_HEADER, group, expected_hashes, WORKFLOW_REPORT)[1]


def digest(path):
    with path.open('rb') as stream:
        return hashlib.file_digest(stream, 'sha256').hexdigest()


def candidate_path(product):
    return ROOT / 'out' / f'crush-{product}-{service_release()}.zip'


def candidate_digest(product, client):
    expected = candidate_path(product)
    if not expected.is_file() or not client.is_file():
        raise ValueError(f'Missing candidate package for {product}')
    measured = digest(client)
    with expected.open('rb') as stream:
        if measured != hashlib.file_digest(stream, 'sha256').hexdigest():
            raise ValueError(f'Mismatched candidate package for {product}')
        try:
            with ZipFile(stream) as bundle:
                names = bundle.namelist()
                entries = {name for name in names if '/' not in name and name.endswith('.cjs')}
                if (len(set(names)) != len(names) or entries != {'runtime.cjs', 'vessel.cjs', product+'.cjs'}
                        or bundle.getinfo('adapters/builtins.json').file_size > 1024 * 1024):
                    raise ValueError('Unexpected contents')
                manifest = json.loads(bundle.read('adapters/builtins.json'))
                if not isinstance(manifest, dict) or manifest.get('version') != service_release():
                    raise ValueError('Unexpected version')
        except (BadZipFile, KeyError, RuntimeError, ValueError) as error:
            raise ValueError(f'Invalid candidate package for {product}') from error
    return measured


def task_hashes(client, vessel):
    package = candidate_digest('vessel', client)
    folder = ROOT / 'tests/cross-device'
    fake = subprocess.run(['node','-e',"process.stdout.write(require('./vessel-fixture.cjs').syntheticCodex())"],
                          cwd=folder,capture_output=True,check=True,timeout=8).stdout
    return (package,digest(vessel),digest(folder/'matrix-peer.cjs'),hashlib.sha256(fake).hexdigest(),
            digest(folder/'task_matrix.py'),digest(folder/'matrix_host.py'))


def message_hashes(client, vessel):
    package = candidate_digest('messages', client)
    folder = ROOT / 'tests/cross-device'
    fake = subprocess.run(['node','-e',"process.stdout.write(require('./message-driver.cjs').fixtureCodex())"],
                          cwd=folder,capture_output=True,check=True,timeout=8).stdout
    return (package,digest(vessel),digest(folder/'message-peer.cjs'),hashlib.sha256(fake).hexdigest(),
            digest(folder/'message_matrix.py'),digest(folder/'matrix_host.py'),digest(folder/'task_matrix.py'))


def workflow_hashes(client, vessel):
    package = candidate_digest('workflow', client)
    folder = ROOT / 'tests/cross-device'
    fake = subprocess.run(['node','-e',"process.stdout.write(require('./workflow-fixture.cjs').codexBody())"],
                          cwd=folder,capture_output=True,check=True,timeout=8).stdout
    return (package,digest(vessel),digest(folder/'workflow-matrix-peer.cjs'),hashlib.sha256(fake).hexdigest(),
            digest(folder/'workflow_matrix.py'),digest(folder/'matrix_host.py'),
            digest(folder/'task_matrix.py'),digest(folder/'message_matrix.py'))


def check_workflows(path, client, vessel, *, record=False):
    if service_release() != '1.0.0' or not client or not vessel:
        raise ValueError('Provide the tested 1.0.0 workflow package and vessel')
    raw = read_workflows(path, workflow_hashes(client, vessel))
    if record:
        retain(REPORTS / WORKFLOW_REPORT, raw)
    print('24 directed workflow paths in 8 groups verified separately from generic task coverage')


def retain(target, raw):
    if target.exists():
        if target.read_bytes() != raw:
            raise ValueError('Refusing to overwrite retained evidence')
    else:
        with target.open('xb') as out:
            out.write(raw)


def check_messages(path, client, vessel, *, record=False):
    if service_release() != '1.0.0' or not client or not vessel:
        raise ValueError('Provide the tested 1.0.0 messages package and vessel')
    raw = read_messages(path, message_hashes(client, vessel))
    if record:
        retain(REPORTS / MESSAGE_REPORT, raw)
    print('24 directed message paths verified independently of the device matrix')


def control_hashes(client, vessel):
    package = candidate_digest('control', client)
    folder = ROOT / 'tests/cross-device'
    hashes = tuple(digest(folder/name) for name in (
        'control-peer.cjs','control_matrix.py','matrix_host.py','task_matrix.py','message_matrix.py','control_assets.py'))
    code = 'import json,control_assets as a; print(json.dumps(a.surface_hashes()))'
    result = subprocess.run([sys.executable, '-B', '-c', code], cwd=folder,
                            capture_output=True, check=True, timeout=45)
    media = json.loads(result.stdout)
    return (package,digest(vessel),*hashes),dict(zip(DEVICES,[media[k] for k in ('linux','darwin','win32','win32')]))


def read_control(path, expected=None, report_name=CONTROL_REPORT):
    if path.stat().st_size > 65536:
        raise ValueError('Unexpected control evidence size')
    raw = path.read_bytes()
    data = list(csv.reader(io.StringIO(raw.decode('utf8')), delimiter='\t'))
    if len(data) != 49 or tuple(data[0]) != CONTROL_HEADER:
        raise ValueError('Expected 48 separate terminal and screen measurements')
    if raw != ''.join('\t'.join(row)+'\n' for row in data).encode('utf8'):
        raise ValueError('Noncanonical control evidence')
    remaining = {(*pair,net,mode) for pair in itertools.permutations(DEVICES,2) for net in PATHS for mode in ACTIONS[1:]}
    versions, links = {}, {}
    common, surfaces = expected if expected is not None else (None,{})
    surfaces = dict(surfaces)
    for number, row in enumerate(data[1:],2):
        key = tuple(row[:4])
        if len(row) != len(CONTROL_HEADER) or key not in remaining:
            raise ValueError('Unexpected or repeated control path')
        remaining.remove(key)
        screen = row[3] == '整屏控制'
        medium = '合成 JPEG 与模拟键鼠' if screen else ('ConPTY 固定回显' if row[1] in DEVICES[2:] else 'PTY 固定回显')
        counts = ['2','6','1','1' if screen else '0','32768' if screen else '0','2','1','1','1','1','2','2']
        if row[6:20] != ['加密中继',medium,*counts] or not re.fullmatch(r'[1-9][0-9]{0,6}',row[20]):
            raise ValueError('Unverified transport, medium or control outcome')
        if screen and int(row[20]) < 1200:
            raise ValueError('Screen trial must include the freeze deadline')
        if not all(re.fullmatch(r'[a-f0-9]{64}',v) for v in row[21:]):
            raise ValueError('Invalid control build digest')
        if common is None:
            common = tuple(row[21:29])
        if tuple(row[21:29]) != common:
            raise ValueError('Inconsistent control service, script or vessel')
        for device, node, media in zip(row[:2],row[4:6],row[29:]):
            if (not re.fullmatch(r'[1-9][0-9]?\.[0-9]{1,3}\.[0-9]{1,3}',node)
                    or tuple(map(int,node.split('.'))) < (22,13,0)
                    or versions.setdefault(device,node) != node or surfaces.setdefault(device,media) != media):
                raise ValueError('Unknown or inconsistent runtime or platform fixture')
        links[key] = (('模拟通过' if screen else '通过'),f'{report_name} L{number}。实机加密中继，{medium}，停测服模拟断网。')
    if surfaces[DEVICES[2]] != surfaces[DEVICES[3]] or len(set(surfaces.values())) != 3:
        raise ValueError('Expected separate Linux, macOS and Windows media')
    return links,raw


def control_note(row,links):
    return links[row['发起端'],row['执行端'],row['路径'],row['业务']]


def check_control(path,client,vessel,*,record=False):
    if service_release() != '1.0.0' or not client or not vessel:
        raise ValueError('Provide the 1.0.0 control package and vessel')
    links,raw = read_control(path,control_hashes(client,vessel))
    if record:
        plan = rows('device-matrix.tsv')
        verify_plan(plan)
        previous = REPORTS / PREVIOUS_CONTROL_REPORT
        prior = links
        if not (REPORTS / CONTROL_REPORT).exists() and previous.is_file():
            prior, _ = read_control(previous, report_name=PREVIOUS_CONTROL_REPORT)
        for row in plan:
            if row['业务'] == '任务协作':
                continue
            result,note = control_note(row,links)
            if row['结果'] != '待验证' and (row['结果'],row['证据或不适用原因']) != control_note(row,prior):
                raise ValueError('Conflicting control evidence')
            row['结果'],row['证据或不适用原因'] = result,note
        out = io.StringIO(newline='')
        writer = csv.DictWriter(out,fieldnames=list(plan[0]),delimiter='\t',lineterminator='\n')
        writer.writeheader()
        writer.writerows(plan)
        retain(REPORTS / CONTROL_REPORT, raw)
        matrix = REPORTS / 'device-matrix.tsv'
        encoded = out.getvalue().encode('utf8')
        if encoded != matrix.read_bytes():
            matrix.write_bytes(encoded)
    print('96 terminal scenarios and 96 simulated-screen scenarios verified on four hardware endpoints')


def partition_bytes(path):
    """Keep the original rows. Only one complete file per network may be joined."""
    sources = list(path) if isinstance(path, (list, tuple)) else [path]
    if len(sources) not in (1, len(PATHS)):
        raise ValueError('Supply one complete report or one report per network')
    header = ('\t'.join(PARTITION_HEADER) + '\n').encode('utf8')
    pieces = {}
    for source in sources:
        if source.stat().st_size > 16384:
            raise ValueError('Unexpected partition evidence size')
        raw = source.read_bytes()
        if len(sources) == 1:
            return raw
        lines = raw.splitlines(keepends=True)
        if (len(lines) != 1 + len(DEVICES) * (len(DEVICES)-1) or lines[0] != header
                or not raw.endswith(b'\n')):
            raise ValueError('Expected a complete isolated network')
        rows = [line.split(b'\t') for line in lines[1:]]
        if any(len(row) != len(PARTITION_HEADER) for row in rows):
            raise ValueError('Malformed isolated network row')
        networks = {row[6] for row in rows}
        if len(networks) != 1:
            raise ValueError('Mixed or missing networks in one report')
        network = networks.pop().decode('utf8')
        if network not in PATHS or network in pieces:
            raise ValueError('Unexpected or repeated network')
        pieces[network] = raw[len(header):]
    return header + b''.join(pieces[network] for network in PATHS)


def read_partitions(path, tasks):
    """Supplement the task test without counting another 24 matrix slots."""
    raw = partition_bytes(path)
    data = list(csv.reader(io.StringIO(raw.decode('utf8')), delimiter='\t'))
    if len(data) != 25 or tuple(data[0]) != PARTITION_HEADER:
        raise ValueError('Expected the full isolated-receiver report')
    if raw != ''.join('\t'.join(row) + '\n' for row in data).encode('utf8'):
        raise ValueError('Noncanonical partition evidence')
    # The task report was validated against a single client and service.
    links, task_bytes = tasks
    builds = task_bytes.decode('utf8').splitlines()[1].split('\t')[12:14]
    remaining = set(links)
    script = None
    elapsed = []
    for row in data[1:]:
        if len(row) != len(PARTITION_HEADER) or (row[0],row[1],row[6]) not in remaining:
            raise ValueError('Unexpected or repeated isolated path')
        remaining.remove((row[0],row[1],row[6]))
        if (not re.fullmatch('[1-9][0-9]{4,6}', row[2]) or int(row[2]) < 45000
                or row[3:6] != ['403','1','1']):
            raise ValueError('Missing lease expiry, refusal, recovery or deduplication')
        script = script or row[9]
        if row[7:9] != builds or not re.fullmatch('[0-9a-f]{64}', script) or row[9] != script:
            raise ValueError('Mismatched service, client or partition script')
        elapsed.append(int(row[2]))
    return raw, script, min(elapsed), max(elapsed)


def check_partitions(path, client, vessel, *, record=False):
    if service_release() != '1.0.0' or not client or not vessel:
        raise ValueError('Provide both tested 1.0.0 builds')
    tasks = read_tasks(REPORTS / TASK_REPORT, task_hashes(client, vessel))
    raw, script, low, high = read_partitions(path, tasks)
    if script != hashlib.sha256((ROOT / 'tests/cross-device/vessel_partition.py').read_bytes()).hexdigest():
        raise ValueError('Stale partition script')
    if record:
        retain(REPORTS / PARTITION_REPORT, raw)
    print(f'24 isolated-receiver faults verified after {low}–{high} ms')


def verify_plan(plan):
    keys = ['发起端', '执行端', '路径', '业务', '状态', '验收条件']
    if len(plan) != 288 or {tuple(row[k] for k in keys) for row in plan} != set(cases()):
        raise ValueError('Expected all distinct device scenarios')
    for row in plan:
        if (row['结果'] not in ('待验证','通过','模拟通过','失败','不适用') or
                (row['结果']=='模拟通过' and row['业务']!='整屏控制') or
                (row['结果'] != '待验证' and not row['证据或不适用原因'].strip())):
            raise ValueError('Invalid or missing device scenario outcome')


def task_note(row, links):
    return links[row['发起端'],row['执行端'],row['路径']]


def record_tasks(path, client, vessel, previous=None):
    if service_release() != '1.0.0' or not client or not vessel:
        raise ValueError('Provide both tested 1.0.0 builds')
    links, raw = read_tasks(path, task_hashes(client, vessel))
    if (REPORTS / PARTITION_REPORT).exists():
        read_partitions(REPORTS / PARTITION_REPORT, (links, raw))
    target = REPORTS / TASK_REPORT
    prior_links = {}
    prior_report = REPORTS / PREVIOUS_TASK_REPORT
    switching = not target.exists() and prior_report.exists()
    if switching:
        prior_links, prior_raw = read_tasks(prior_report, report_name=PREVIOUS_TASK_REPORT)
    if target.exists() and target.read_bytes() != raw:
        if not previous or target.samefile(previous):
            raise ValueError('Preserve the archived evidence before recording another build')
        prior_links, prior_raw = read_tasks(previous)
        if target.read_bytes() != prior_raw:
            raise ValueError('Previous run does not match the retained evidence')
    plan = rows('device-matrix.tsv')
    verify_plan(plan)
    for row in plan:
        if row['业务'] != '任务协作':
            continue
        note = task_note(row, links)
        expected_note = task_note(row,prior_links) if prior_links else note
        if row['结果'] != '待验证' and (row['结果'] != '通过' or row['证据或不适用原因'] != expected_note):
            raise ValueError('Conflicting task evidence')
        row['结果'] = '通过'
        row['证据或不适用原因'] = note
    out = io.StringIO(newline='')
    writer = csv.DictWriter(out,fieldnames=list(plan[0]),delimiter='\t',lineterminator='\n')
    writer.writeheader()
    writer.writerows(plan)
    if switching:
        if prior_report.read_bytes() != prior_raw:
            raise ValueError('Previous report changed during verification')
        retain(target, raw)
    elif prior_links:
        if target.read_bytes() != prior_raw or previous.read_bytes() != prior_raw:
            raise ValueError('Previous evidence changed during verification')
        target.write_bytes(raw)
    elif not target.exists():
        with target.open('xb') as stream:
            stream.write(raw)
    matrix = REPORTS / 'device-matrix.tsv'
    encoded = out.getvalue().encode('utf8')
    if encoded != matrix.read_bytes():
        matrix.write_bytes(encoded)


def verify_matrix():
    plan = rows('device-matrix.tsv')
    binaries, versions = set(), {}
    for report in (TASK_REPORT, PARTITION_REPORT, MESSAGE_REPORT, CONTROL_REPORT, WORKFLOW_REPORT):
        if (REPORTS / report).is_file():
            for item in rows(report):
                binaries.add(item.get('服务端 SHA256', item.get('舰艇 SHA256')))
                for field in ('发起端', '执行端', '调度端'):
                    version = item.get(field+' Node')
                    if version and versions.setdefault(item[field],version) != version:
                        raise ValueError('Inconsistent Node version across the same device release')
    if len(binaries) > 1:
        raise ValueError('Different vessel builds in one device release')
    verify_plan(plan)
    if (REPORTS / MESSAGE_REPORT).exists():
        read_messages(REPORTS / MESSAGE_REPORT)
    if (REPORTS / WORKFLOW_REPORT).exists():
        read_workflows(REPORTS / WORKFLOW_REPORT)
    control = REPORTS / CONTROL_REPORT
    if not control.exists():
        control = REPORTS / PREVIOUS_CONTROL_REPORT
    if control.exists():
        links, _ = read_control(control, report_name=control.name)
        for item in plan:
            if item['业务'] != '任务协作':
                result, note = control_note(item, links)
                if (result,note) != (item['结果'],item['证据或不适用原因']):
                    raise ValueError('Missing or overstated control evidence')
    elif any(r['业务']!='任务协作' and r['结果'] in ('通过','模拟通过') for r in plan):
        raise ValueError('Missing control evidence')
    previous = not (REPORTS / TASK_REPORT).exists() and not (REPORTS / PARTITION_REPORT).exists()
    name = PREVIOUS_TASK_REPORT if previous else TASK_REPORT
    partitions = REPORTS / (PREVIOUS_PARTITION_REPORT if previous else PARTITION_REPORT)
    if partitions.exists() or any(r['业务']=='任务协作' and r['结果']=='通过' for r in plan):
        tasks = read_tasks(REPORTS / name, report_name=name)
        links, _ = tasks
        if partitions.exists():
            read_partitions(partitions, tasks)
        for row in plan:
            if row['业务']=='任务协作' and (row['结果'] != '通过' or
                                            row['证据或不适用原因'] != task_note(row, links)):
                raise ValueError('Incomplete or misattributed task evidence')
    print('288 scenarios', dict(Counter(r['结果'] for r in plan)))


def verify_candidate(vessel):
    artifacts = (TASK_REPORT, PARTITION_REPORT, MESSAGE_REPORT, CONTROL_REPORT, WORKFLOW_REPORT)
    if any(not (REPORTS / report).is_file() for report in artifacts):
        raise ValueError('Incomplete candidate device evidence')
    verify_matrix()
    check_partitions(REPORTS / PARTITION_REPORT, candidate_path('vessel'), vessel)
    check_messages(REPORTS / MESSAGE_REPORT, candidate_path('messages'), vessel)
    check_control(REPORTS / CONTROL_REPORT, candidate_path('control'), vessel)
    check_workflows(REPORTS / WORKFLOW_REPORT, candidate_path('workflow'), vessel)


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--record-local',type=Path,help='Record one complete packaged Ubuntu settings lookup')
    parser.add_argument('--check-context',type=Path,help='Compare the separate settings-context run with its versioned notes')
    parser.add_argument('--check-plugins', type=Path, help='Match the isolated IM and MCP checks to the same build')
    task_mode = parser.add_mutually_exclusive_group()
    task_mode.add_argument('--verify-candidate', type=Path, metavar='BRIDGE',
                           help='Require all five current reports and match this Rust binary with all packaged clients')
    task_mode.add_argument('--record-tasks', type=Path, help='Validate and record a full four-device task run')
    task_mode.add_argument('--check-partitions', type=Path, nargs='+', help='Verify the complete fault report or both network reports')
    task_mode.add_argument('--record-partitions', type=Path, nargs='+', help='Retain verified faults from one full or two network reports')
    task_mode.add_argument('--check-messages', type=Path, help='Verify full four-device message evidence')
    task_mode.add_argument('--record-messages', type=Path, help='Verify and retain independent message evidence')
    task_mode.add_argument('--record-workflows',type=Path,help='Retain four-device engineering runs')
    task_mode.add_argument('--check-workflows',type=Path,help='Verify all workflow receipts and fixture hashes')
    task_mode.add_argument('--record-control',type=Path,help='Retain 48 directed control flows with typed coverage')
    task_mode.add_argument('--check-control',type=Path,help='Verify the control ZIP, service, test sources and per-OS media')
    parser.add_argument('--previous-task-run', type=Path, help='Separate preserved copy of superseded task evidence')
    parser.add_argument('--task-client', type=Path, help='Tested vessel client ZIP')
    parser.add_argument('--task-vessel', type=Path, help='Tested Rust bridge binary')
    args = parser.parse_args()
    if args.previous_task_run and not args.record_tasks:
        parser.error('--previous-task-run requires --record-tasks')
    if args.record_tasks:
        if not args.task_client or not args.task_vessel:
            parser.error('Recording task evidence requires both --task-client and --task-vessel')
        record_tasks(args.record_tasks,args.task_client,args.task_vessel,args.previous_task_run)
    elif args.check_partitions or args.record_partitions:
        if not args.task_client or not args.task_vessel:
            parser.error('Partition verification requires both --task-client and --task-vessel')
        check_partitions(args.check_partitions or args.record_partitions, args.task_client, args.task_vessel,
                         record=bool(args.record_partitions))
    elif args.check_messages or args.record_messages:
        if not args.task_client or not args.task_vessel:
            parser.error('Messages verification requires both --task-client and --task-vessel')
        check_messages(args.check_messages or args.record_messages, args.task_client, args.task_vessel,
                       record=bool(args.record_messages))
    elif args.record_workflows or args.check_workflows:
        check_workflows(args.record_workflows or args.check_workflows,args.task_client,args.task_vessel,
                        record=bool(args.record_workflows))
    elif args.record_control or args.check_control:
        check_control(args.record_control or args.check_control,args.task_client,args.task_vessel,
                      record=bool(args.record_control))
    elif args.task_client or args.task_vessel:
        parser.error('Build paths require a task, message, workflow, control or partition report')
    if args.check_plugins and not args.check_context:
        parser.error('--check-plugins requires --check-context')
    if args.record_local:
        record_lookup(args.record_local, args.check_context, args.check_plugins)
    elif args.check_context:
        verify_context(args.check_context, plugins=args.check_plugins)
    verify_features()
    if args.verify_candidate:
        verify_candidate(args.verify_candidate)
    else:
        verify_matrix()
