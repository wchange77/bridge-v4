"""Cross-check the 1.0 candidate, using only local, redacted evidence. Never writes a release approval."""
import argparse
import ast
from collections import Counter
from contextlib import redirect_stdout
import hashlib
import io
import json
from pathlib import Path
import re

import check_matrix as matrix
import packaged_summary as desktop

ROOT = Path(__file__).resolve().parents[1]
REPORTS = ROOT / 'reports'
# This verifier pins the archived 1.0.0 inputs independently of the live matrix.
STEM = '2026-12-18-crush-100'
VERSION = '1.0.0'
OLD = '0.9.9'
SUMMARY = REPORTS / f'{STEM}-acceptance.json'
EXTERNAL = ('真实 IM', '物理手机', '实际云端', '真实模型')
CAPABILITIES = {
    'Crush + Cindy': ('上游兼容', '会话数据与升级', '分发与正式安装'),
    'T3 Code': ('多实例 Provider', '原生能力与恢复'),
    'Kettu': ('插件与设备协作', '远程终端', '整屏控制', '可视化工作流'),
    'Orca': ('工程调度与任务归属', '独立审查', '实测回执', '异常恢复', '可选外部执行接口'),
    'Antumi': ('统一审批中心', '常驻智能体、技能与额度'),
    'Paseo': ('独立运行服务', '跨端共享同一插件实例'),
    'GUGU': ('持久身份', '离线交接', '技能去重', '资源监控'),
    'Pontia': ('手机 PWA', '原生额度', '话题', '依赖调度', '项目记忆'),
}
# A reference denotes a passed check within its stated scope only. No desktop test
# implies a real account, a physical display, or a signed OS installation.
ADVERSARIAL = {
    '原生 Codex 登出': ('实机空目录 CLI 和模拟桌面退出登录', 'cli/codex ui/logout ui/logout-zero tests/node'),
    'Mac 不安装 Codex': ('模拟 Darwin 扫描，实机未核对用户安装', 'tests/plugins'),
    'Gemini 网页已登录、CLI 未登录': ('模拟 CLI 授权挑战，网页账号待验', 'tests/plugins tests/node'),
    'DeepSeek 桌面可用、API 未配置': ('模拟目录和授权，未调用计费 API', 'tests/plugins tests/node desktop'),
    '原生会话被其他进程使用': ('合成用户双进程占用', 'ui/busy tests/node'),
    '私有会话导入时原引擎不可用': ('实机合成私有标记和只读历史', 'device/history ui/archive ui/switch tests/node'),
    '插件升级时正在运行': ('模拟活动任务与桌面插件', 'ui/upgrade-active tests/node'),
    '同一手机消息重复投递': ('手机协议模拟，实机传输', 'matrix/messages tests/messages tests/mobile'),
    '执行过程中网络断开': ('四机两网受控断线，模拟原生任务', 'matrix/tasks matrix/partitions tests/vessel'),
    '舰艇重启': ('隔离舰艇真进程，模拟 Agent', 'tests/vessel tests/workflow'),
    '远程桌面冻结': ('模拟屏幕，隔离桌面输入回显', 'ui/control-direct ui/control-pair model/ControlPause matrix/control'),
    '工作树仍有 Agent 运行': ('模拟占用、异常退出和待核对状态', 'tests/node device/core model/LedgerRecovery'),
    '插件崩溃': ('合成原生命令崩溃，独立引擎继续', 'tests/node'),
    '重装应用': ('合成用户升级和独立副本恢复，实机重装待验', 'ui/rollback-0510 ui/rollback-095 ui/rollback-099 device/upgrade'),
    '卸载 Pi': ('隔离桌面卸载、重开和原生对话', 'ui/pi ui/native'),
    '停用外部 Orca': ('未启用外部调度器，模拟普通对话和插件', 'ui/plugins tests/node'),
}
MODELS = {'LedgerFirstOpen', 'LedgerRecovery', 'ProfileBinding', 'WorkflowDependencies', 'WorkflowGate',
          'ControlPause', 'ApprovalGate'}
GROUPS = {'node', 'plugins', 'host', 'rust', 'vessel', 'control', 'messages', 'mobile', 'workflow', 'serviceRoundTrips'}
MATRICES = {'tasks': (STEM + '-matrix.tsv', 'vessel'), 'partitions': (STEM + '-partitions.tsv', 'vessel'),
            'messages': (STEM + '-messages.tsv', 'messages'), 'control': (STEM + '-control.tsv', 'control'),
            'workflow': (STEM + '-workflow.tsv', 'workflow')}


def require(ok, why):
    if not ok:
        raise ValueError(why)


def sha(path):
    require(path.is_file() and not path.is_symlink(), 'Missing or linked evidence ' + path.name)
    with path.open('rb') as stream:
        return hashlib.file_digest(stream, 'sha256').hexdigest()


def foreign_artifacts(work):
    build = work / 'build-100'
    files = {'mac/app.asar': build / 'mac-shell/舰桥.app/Contents/Resources/app.asar',
             'win/app.asar': build / 'win-shell/resources/app.asar'}
    for suffix in ('macos-arm64-unsigned.tar.gz', 'windows-x64-unsigned.zip'):
        name = f'crush-{VERSION}-{suffix}'
        files[name] = work / 'ship' / name
    return {key: sha(path) for key, path in files.items()}


def unique(fields):
    result = dict(fields)
    require(len(result) == len(fields), 'Duplicate JSON key')
    return result


def valid_hash(value):
    return isinstance(value, str) and bool(re.fullmatch(r'[0-9a-f]{64}', value))


def ledger(text):
    rows = [[v.strip() for v in row.removeprefix('|').removesuffix('|').split('|')] for row in text.splitlines()
            if row.startswith('| ') and not row.startswith(('| 来源 |', '| 验收项 |'))]
    require(all(len(r) in (7, 8) and all(r) for r in rows), 'Incomplete ledger row')
    projects = [(r[0], r[1]) for r in rows if len(r) == 8]
    expected = [(project, name) for project, names in CAPABILITIES.items() for name in names]
    require(Counter(projects) == Counter(expected), 'Changed, missing or duplicate integration capability')
    outside = [r[0] for r in rows if len(r) == 7]
    require(Counter(outside) == Counter(EXTERNAL), 'External checks must remain distinct')


def check_devices(d):
    require(d['runtimePath'] == [OLD, VERSION, OLD, VERSION], 'Wrong runtime round trip')
    platforms = d['systems']
    expected = [('ubuntu', 'linux'), ('mac', 'darwin'), ('desktop', 'win32'), ('laptop', 'win32')]
    require(Counter((p['role'], p['os']) for p in platforms) == Counter(expected), 'Expected four distinct roles')
    common = {'approval', 'history', 'core', 'upgrade'}
    require(set(d['probeSha256']) == common | {'archive'} and all(map(valid_hash, d['probeSha256'].values())),
            'Wrong public probe set')
    for item in platforms:
        markers = item['markerSha256']
        require(set(markers) == common | ({'archive'} if item['os'] == 'win32' else set()) and
                all(map(valid_hash, markers.values())), 'Incomplete hardware probes')
    for name in d['probeSha256']:
        stamps = [item['markerSha256'][name] for item in platforms if name in item['markerSha256']]
        require(len(set(stamps)) == len(stamps), 'Duplicated hardware probe')
    return {'device/' + name for name in common}


def check_desktop(ui):
    require(ui['version'] == VERSION and ui['passed'] == len(desktop.CASES) and ui['passedByArea'] == desktop.AREAS,
            'Incomplete or mixed Ubuntu scenarios')
    require(set(ui['rollbacks']) == set(desktop.ROLLBACK), 'Missing rollback')
    for case, pair in ui['rollbacks'].items():
        require(pair['boots'] == desktop.expected_roundtrip(ui, case), 'Wrong rollback package or order')
    require(ui['rollbacks']['rollback-0510']['schemas'] == [177, 179, 177, 179], 'Missing original schema restore')
    require(set(ui['inputPause']) == desktop.PAIRED, 'Missing freeze checks')
    for case, observed in ui['inputPause'].items():
        desktop.input_pause(case, observed)
    desktop.idle_samples(ui['idleSamples'])
    return {'ui/' + case for case in desktop.CASES}


# Exactly two TypeScript files lost three ordinary comments after the desktop
# run. Reconstruct its original Git tree in memory when checking the build.
TEST_TREE = '2655a489e0798b34c56a92dd84bdbed7db095853'
SOURCE_TREE = '136e47c58d7498b64785adce7ecad5429d29f706'
VITE = '92cde55a948d2b4095f766be71ef2f5957bcde974305aa9a0888afb1ca324537'
REMOVED = {
    'apps/desktop/src/main/maker-ipc/pluginEnginesIpc.ts': (
        40, b'// A completed turn can fill in a missing verdict for the same native account.\n'
            b'// It cannot supersede a current probe, another profile, or the live catalogue.\n'),
    'apps/desktop/src/shared/crushNative.ts': (
        57, b'    // A previous native turn confirms the harness, not a chargeable API route.\n'),
}


def check_transition(source, suites, electron):
    require(source['tree'] == SOURCE_TREE and suites['tree'] == electron['tree'] == TEST_TREE and
            suites['version'] == VERSION, 'Desktop evidence belongs to another tree')
    transition = source['testedSource']
    require(source['patchSha256'] == '707d9dcbe983f9f5973ca64061abc27efe08e4cfccc875f2dac1ff83a56f3c8c' and
            transition['patchSha256'] == 'b792409fe0e28835d9edd857c5b2f1d698aee0b81448c3e2749b199874e8e72a' and
            transition['tree'] == TEST_TREE and transition['removedComments'] ==
            {key: data.count(b'\n') for key, (_, data) in REMOVED.items()}, 'Unreviewed source transition')
    require(source['viteEntries'] == transition['viteEntries'] == 1547 and
            source['viteSha256'] == transition['viteSha256'] == VITE and
            source['focused'] == {'files': 5, 'pass': 60, 'fail': 0} and
            sorted(source['matchedPlatforms']) == sorted(transition['matchedPlatforms']) == ['linux', 'mac', 'win'],
            'Missing cross-platform build comparison or targeted tests')


def verify_test_tree(repo):
    import subprocess

    def git(*args):
        return subprocess.check_output(['git', '-C', repo, '--no-replace-objects', *args])

    def oid(kind, data):
        return hashlib.sha1(kind + b' ' + str(len(data)).encode() + b'\0' + data).digest()

    def restore(tree, prefix):
        content = bytearray()
        for entry in git('ls-tree', '-z', tree).split(b'\0')[:-1]:
            header, name = entry.split(b'\t', 1)
            mode, kind, obj = header.split()
            key = prefix + name.decode('utf8', 'surrogateescape')
            digest = bytes.fromhex(obj.decode())
            if key in REMOVED:
                require(kind == b'blob' and mode == b'100644', 'Unexpected source entry')
                offset, comments = REMOVED[key]
                lines = git('cat-file', 'blob', obj).splitlines(keepends=True)
                lines.insert(offset, comments)
                digest = oid(b'blob', b''.join(lines))
            elif kind == b'tree' and any(k.startswith(key + '/') for k in REMOVED):
                digest = restore(obj, key + '/')
            content.extend(mode.lstrip(b'0') + b' ' + name + b'\0' + digest)
        return oid(b'tree', content)

    require((Path(repo) / '.git').is_dir() and
            not git('diff', '--cached', '--name-only', '-z', SOURCE_TREE, '--') and
            not git('diff', '--name-only', '-z', '--') and restore(SOURCE_TREE, '').hex() == TEST_TREE,
            'Desktop change was more than the reviewed comment removal')


def check_host(host):
    first = host['firstRun']
    again = host['focusedRerun']
    for run in (first, again):
        require(all(type(run[k]) is int and run[k] >= 0 for k in ('pass', 'fail', 'skipped', 'cancelled', 'tests')) and
                run['todo'] == 0 and run['tests'] == run['pass'] + run['fail'] + run['skipped'] + run['cancelled'],
                'Partial Host run')
    unresolved = first['fail'] + first['cancelled']
    require(first['tests'] == 9188 and first['skipped'] == host['skipped'] == 70 and
            again['cancelled'] == again['fail'] == host['fail'] == 0 and again['pass'] >= unresolved and
            host['overlapExcluded'] == again['pass'] - unresolved and
            host['pass'] == first['pass'] + unresolved == 9118, 'Repeated or missing Host evidence')


def check_bindings(compat, ui, suites, electron):
    require(compat['release'] == VERSION and compat['deployment'] is False and compat['accounts'] == 'synthetic'
            and compat['baseline'] == '0.5.10', 'Unexpected release scope')
    source = compat['source']
    check_transition(source, suites, electron)
    artifacts = compat['artifactsSha256']
    required = {'linux/bridge', 'linux/app.asar', 'bridge_1.0.0_amd64.deb'} | {
        'crush-' + name + '-' + VERSION + '.zip' for name in ('control', 'messages', 'orca', 'runtime', 'vessel', 'workflow')}
    require(set(ui['artifactsSha256']) == required and ui['artifactsSha256'].items() <= artifacts.items()
            and set(artifacts) == required | {'mac/app.asar', 'win/app.asar', 'crush-1.0.0-macos-arm64-unsigned.tar.gz',
                                             'crush-1.0.0-windows-x64-unsigned.zip'}
            and all(map(valid_hash, artifacts.values())), 'Artifact mismatch')
    require(suites['files'] == 5728 and suites['passed'] == 115250 and suites['skipped'] == 350 and
            suites['failed'] == suites['todo'] == 0 and suites['shards'] == 5 and
            suites['fileSetSha256'] == 'baba62a5ab46fb55f8624885f3fb029ce4dedcb7e6b6cb69364c5659853bbf4b',
            'Incomplete desktop suite or changed test list')
    rest = suites['supplements']
    require(rest['newlyCovered'] + rest['stillSkipped'] == suites['skipped'] and
            rest['stillSkipped'] == sum(suites['skippedByFile'].values()) and
            min(rest['newlyCovered'], rest['stillSkipped']) >= 0, 'Inconsistent optional coverage')
    require(electron['passed'] == electron['plannedCases'] == 5178 and electron['shards'] == 36 and
            len(electron['pages']) == electron['plannedPages'] == 310 and
            sum(page['passed'] for page in electron['pages'].values()) == sum(electron['themes'].values()) == 5178 and
            all(valid_hash(electron[k]) for k in ('screenshotsSha256', 'overviewsSha256')) and
            electron['planSha256'] == 'f4d27fb5454f86b634951cce218198554dc89cba3192746fe0106ba867e14837',
            'Incomplete Electron coverage or changed test plan')
    groups = compat['evidenceGroups']
    require(GROUPS <= groups.keys() and all(row['fail'] == 0 and row['pass'] > 0 for row in groups.values()),
            'Missing or failed execution group')
    check_host(groups['host'])
    models = compat['tlc']['models']
    require(set(models) == MODELS and sum(row['distinct'] for row in models.values()) == 1059 and
            sum(len(row['mutationChecks']) for row in models.values()) == 45 and
            all(row['distinct'] > 0 and row['mutationChecks'] for row in compat['tlc']['models'].values()),
            'Missing formal checks or counterexamples')
    require(compat['cliOffline']['codex'] == compat['cliOffline']['claude'] == 'signed-out blocked',
            'Missing offline CLI evidence')
    return {'desktop', 'cli/codex'} | {'tests/' + k for k in groups} | {'model/' + k for k in MODELS}


def check_history(compat):
    tree = ast.parse((ROOT / 'tests/recovery/compatibility.py').read_text(encoding='utf8'))
    previous, = [ast.literal_eval(node.value) for node in tree.body if isinstance(node, ast.Assign)
                 and getattr(node.targets[0], 'id', '') == 'PREVIOUS']
    gateways = compat['standaloneGateways']
    require(compat['isolatedServiceRoundTrips'] == previous and sorted(gateways) == ['agy', 'codex', 'deepseek', 'gemini']
            and compat['evidenceGroups']['serviceRoundTrips']['pass'] == len(previous) + len(gateways),
            'Incomplete historical service checks')
    versions = {'0.5.11', '0.6.0', '0.6.5', '0.7.0', '0.7.5', '0.8.0', '0.8.5', '0.9.0', '0.9.5', OLD}
    changes = compat['pluginUpgradeDecisions']
    require(set(changes) == versions and all(r == {'current': 2, 'upgrade': 6} for r in changes.values()),
            'Incomplete plugin compatibility decisions')


INPUTS = STEM + '-inputs.sha256'
INPUT_PATHS = 'd07d50ed31b9784e2b6d4ac4598454c43448c32a75c81fd154fbbc6d692706ef'


def input_names(rows):
    # Authenticate the ordered allowlist before opening any path named in a report.
    names = [row[66:] for row in rows]
    require(len(names) == 612 and all(valid_hash(row[:64]) and row[64:66] == '  ' for row in rows) and
            hashlib.sha256(''.join(n + '\n' for n in names).encode()).hexdigest() == INPUT_PATHS,
            'Changed public input list')
    return names


def check_inputs(index):
    manifest = REPORTS / INPUTS
    require(index['sha256'] == sha(manifest), 'Different candidate input manifest')
    rows = manifest.read_text(encoding='utf8').splitlines()
    names = input_names(rows)
    require(index['files'] == len(names), 'Missing candidate inputs')
    for name, row in zip(names, rows):
        base = ROOT if name.startswith('next/') else ROOT.parent
        path = base / name.removeprefix('next/')
        require(path.resolve() == path.absolute() and sha(path) == row[:64], 'Changed input ' + name)


def check_packages(rebuilt, artifacts, local=False):
    packages = rebuilt['archives']
    plugins = {f'crush-{name}-{VERSION}.crush' for name in ('agy','claude','codex','deepseek','gemini','vessel')}
    plugins.update({'crush-net-kit-1.2.1.crush','crush-history-0.5.2.crush','optional/crush-pi-1.0.0.crush'})
    services = {k: value for k,value in artifacts.items() if k.endswith('.zip') and not k.endswith('unsigned.zip')}
    require(len(services) == 6 and services.items() <= packages.items() and set(packages) == plugins | services.keys()
            and all(map(valid_hash, packages.values())) and rebuilt['files'] == 502 and
            valid_hash(rebuilt['inventorySha256']), 'Missing or inconsistent package rebuild')
    if not local:
        return
    out = ROOT / 'out'
    inventory = {}
    for name in sorted(packages):
        require(sha(out / name) == packages[name], 'Changed package ' + name)
        inventory[name] = packages[name]
    for name in ('SHA256SUMS', 'optional/SHA256SUMS'):
        inventory[name] = sha(out / name)
    for name in services:
        folder = out / name.removeprefix('crush-').removesuffix('.zip')
        desktop.check_bundle(folder, out / name)
        for path in folder.rglob('*'):
            if path.is_file():
                inventory[path.relative_to(out).as_posix()] = sha(path)
    payload = ''.join(f'{inventory[key]}  {key}\n' for key in sorted(inventory)).encode()
    require(len(inventory) == rebuilt['files'] and
            hashlib.sha256(payload).hexdigest() == rebuilt['inventorySha256'], 'Package output drift')


def check_incremental(plan, native):
    from electron_summary import batch_pages, expected_cases, manifest_digest
    cases = expected_cases(plan)
    coverage = plan['coverage']
    require(coverage['base'] == OLD and coverage['changedCount'] == 7 and not coverage['uncovered'] and
            len(coverage['selected']) == 35 and len(cases) == 988 and
            manifest_digest(cases.items()) == '8b9bb7483b8b49d62a8bb932fe9779bc26c2c9ab729d424688c05c5602ae598c',
            'Stale incremental plan')
    require(batch_pages(plan, '25/35', SOURCE_TREE) == ['crush-native'], 'Wrong native smoke selection')
    subset = [(key, page) for key, page in cases.items() if page == 'crush-native']
    require(native['tree'] == SOURCE_TREE and native['passed'] == len(subset) == 6 and
            set(native['pages']) == {'crush-native'} and native['planSha256'] == manifest_digest(subset) and
            all(valid_hash(native[k]) for k in ('screenshotsSha256', 'overviewsSha256')), 'Wrong native probe')


def check_sources(compat, ui):
    check_inputs(compat['inputManifest'])
    check_packages(compat['rebuild'], compat['artifactsSha256'])
    source = compat['source']
    patch = ROOT / 'cindy/bridge-personal.patch'
    require(source['patchSha256'] == sha(patch) and ("const expectedTree = '" + source['tree'] + "';") in
            (ROOT / 'cindy/prepare.mjs').read_text(encoding='utf8'), 'Wrong desktop patch or tree')
    manifest = ROOT / 'tests/workflow/checks/sources.sha256'
    rows = manifest.read_text(encoding='utf8').splitlines()
    require(sha(manifest) == compat['tlc']['sourcesSha256'] and len(rows) == compat['tlc']['inputs'],
            'Reviewed input list changed')
    seen = set()
    for line in rows:
        fingerprint, rel = line.split('  ', 1)
        path = ROOT / rel
        base = ROOT.parent / 'rust/kernel/src/vessel/runs' if rel.startswith('../rust/kernel/src/vessel/runs/') else ROOT
        require(rel not in seen and not Path(rel).is_absolute() and path.resolve().is_relative_to(base) and
                sha(path) == fingerprint, 'Formal input drift')
        seen.add(rel)
    scripts = ui['testsSha256']
    require({'tests/packaged-history.sh', 'tests/packaged-history.cjs', 'tests/packaged_summary.py',
             'tests/packaged-pair.cjs'} <= set(scripts), 'Missing desktop test sources')
    for rel, fingerprint in scripts.items():
        require(rel.startswith('tests/') and (ROOT / rel).resolve().is_relative_to(ROOT / 'tests') and
                sha(ROOT / rel) == fingerprint, 'Desktop test changed')


def check_matrix_binding(kind, records, artifacts):
    product = MATRICES[kind][1]
    field = {'vessel': '客户端', 'control': '远控包', 'messages': '消息包', 'workflow': '工作流包'}[product] + ' SHA256'
    binary = ('服务端' if product == 'vessel' else '舰艇') + ' SHA256'
    require(len(records) == (48 if kind == 'control' else 24) and all(
        row[field] == artifacts[f'crush-{product}-{VERSION}.zip'] and row[binary] == artifacts['linux/bridge']
        for row in records), 'Wrong matrix package or bridge')
    if kind == 'workflow':
        # Each group has one executor and two verifiers with separate receipts.
        # read_workflows also matches the count to the precise role and path.
        counts = Counter(r['实测回执数'] for r in records)
        require(counts == {'1': 8, '2': 16}, 'Missing workflow execution receipts')


def build(with_artifacts=False):
    require(matrix.release() == VERSION, 'Unexpected candidate')
    paths = set()
    def report(name):
        paths.add(name)
        return json.loads((REPORTS / name).read_bytes(), object_pairs_hook=unique)
    compat, ui, suites, electron = [report(f'{STEM}-{kind}.json') for kind in
                                    ('compatibility', 'ubuntu', 'desktop', 'electron')]
    checked = check_bindings(compat, ui, suites, electron) | check_desktop(ui) | check_devices(compat['physicalDevices'])
    check_history(compat)
    check_incremental(report(f'{STEM}-plan.json'), compat['nativePage'])
    check_sources(compat, ui)
    ledger_name = 'fusion-acceptance.md'
    ledger((REPORTS / ledger_name).read_text(encoding='utf8'))
    paths.update([ledger_name, INPUTS, 'device-matrix.tsv', 'feature-check.tsv', matrix.SUPPLEMENTAL_NOTES[VERSION]])
    for kind, (name, _) in MATRICES.items():
        paths.add(name)
        check_matrix_binding(kind, matrix.rows(name), compat['artifactsSha256'])
        checked.add('matrix/' + kind)
    with redirect_stdout(io.StringIO()):
        if with_artifacts:
            import os
            verify_test_tree(ROOT / '.work/cindy-100')
            live = desktop.inputs()
            require(all(ui[key] == value for key, value in live.items()), 'Different local Ubuntu build or scripts')
            require(live['artifactsSha256'] | foreign_artifacts(ROOT / '.work') == compat['artifactsSha256'],
                    'Different desktop packages')
            check_packages(compat['rebuild'], compat['artifactsSha256'], local=True)
            matrix.verify_candidate(Path(os.environ['CRUSH_QA_VESSEL']))
            matrix.verify_features()
        else:
            matrix.verify_matrix()
            matrix.verify_evidence(matrix.rows('feature-check.tsv'))
    cases = []
    for scenario, (scope, references) in ADVERSARIAL.items():
        require(set(references.split()) <= checked, 'Missing checks for ' + scenario)
        cases.append({'scenario': scenario, 'scope': scope, 'checked': references.split()})
    return {
        'version': VERSION, 'tree': compat['source']['tree'], 'desktopTestTree': suites['tree'],
        'scope': 'candidate-only', 'deployment': False,
        'baseline': compat['baseline'], 'capabilities': CAPABILITIES, 'adversarial': cases, 'externalPending': EXTERNAL,
        'openChecks': ['四机签名与图形安装、升级、回退和重装', 'Windows 受限令牌',
                       '真实屏幕与直接数据路径', '原生账号切换、会话占用和跨设备恢复'],
        'reportsSha256': {name: sha(REPORTS / name) for name in sorted(paths)},
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--with-artifacts', action='store_true', help='also match the built packages, bridge and settings')
    parser.add_argument('--record', action='store_true', help='create a new report after checking the actual build')
    args = parser.parse_args()
    payload = json.dumps(build(args.record or args.with_artifacts), ensure_ascii=False, indent=2) + '\n'
    if args.record:
        with SUMMARY.open('x', encoding='utf8', newline='\n') as out:
            out.write(payload)
    else:
        require(SUMMARY.read_bytes() == payload.encode('utf8'), 'Acceptance summary or bound evidence changed')
    print(f'{VERSION} 仅候选验收，{sum(map(len,CAPABILITIES.values()))} 项能力，'
          f'{len(ADVERSARIAL)} 种对抗场景，{len(EXTERNAL)} 组外部环境待验。未批准正式部署。')


if __name__ == '__main__':
    main()
