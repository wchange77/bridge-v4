"""Bind isolated Ubuntu desktop scenarios to one release and emit only aggregate evidence."""
import argparse
import hashlib
import json
import math
import os
from pathlib import Path
import re
import subprocess
import sys
from zipfile import ZipFile

ROOT = Path(__file__).resolve().parents[1]
AREAS = {
    '升级和恢复': ['baseline', 'upgrade-0511', 'upgrade', 'upgrade-065', 'upgrade-070', 'upgrade-075',
                 'upgrade-080', 'upgrade-085', 'upgrade-090', 'upgrade-095', 'upgrade-099', 'rollback-0510', 'rollback-095', 'rollback-099', 'upgrade-active', 'pending'],
    '本机对话和引擎': ['native', 'pi', 'archive', 'changed', 'no-schema', 'mismatch', 'logout', 'logout-zero',
                  'switch', 'review', 'draft', 'restart', 'busy', 'features'],
    '插件及设置': ['resident', 'plugins', 'management', 'catalog', 'settings', 'settings-context', 'settings-plugins'],
    '任务和消息': ['vessel', 'messages'],
    '工程协作': ['workflow'],
    '远程终端和整屏': ['control', 'control-pair', 'control-direct'],
    '空闲退出': ['idle'],
}
CASES = tuple(case for group in AREAS.values() for case in group)
PLUGIN_IDS = {'bridge-agy', 'bridge-claude', 'bridge-codex', 'bridge-deepseek', 'bridge-gemini',
              'bridge-history', 'bridge-vessel', 'crush-net-kit'}


def require(value, message):
    if not value:
        raise ValueError(message)


def digest(path):
    with path.open('rb') as stream:
        return hashlib.file_digest(stream, 'sha256').hexdigest()


def check_bundle(folder, archive):
    require(folder.is_dir() and not folder.is_symlink(), 'Missing independent service')
    members = {}
    for path in folder.rglob('*'):
        require(not path.is_symlink(), 'Unexpected service link')
        if not path.is_dir():
            require(path.is_file(), 'Non-file in service')
            members[path.relative_to(folder).as_posix()] = path
    with ZipFile(archive) as stored:
        require('SHA256SUMS' in members and sorted(members) == sorted(stored.namelist()),
                'Missing, duplicate or extra service member')
        for name, path in members.items():
            require(path.stat().st_size == stored.getinfo(name).file_size and
                    path.read_bytes() == stored.read(name), 'Service differs from release ZIP')


def inputs():
    versions = json.loads((ROOT / 'cindy/version.json').read_bytes())
    version, service = versions.get('desktop'), versions.get('agents')
    require(all(isinstance(v, str) and re.fullmatch(r'[0-9]+\.[0-9]+\.[0-9]+', v)
                for v in (version, service)), 'Invalid desktop or service version')
    shell = ROOT / '.work/build-100/linux-shell'
    deb = f'bridge_{version}_amd64.deb'
    artifacts = {'linux/app.asar': digest(shell / 'resources/app.asar'),
                 'linux/bridge': digest(Path(os.environ['CRUSH_QA_VESSEL'])),
                 deb: digest(ROOT / '.work/ship' / deb)}
    for name in ('control', 'messages', 'orca', 'runtime', 'vessel', 'workflow'):
        folder = ROOT / 'out' / f'{name}-{service}'
        archive = folder.with_name(f'crush-{name}-{service}.zip')
        check_bundle(folder, archive)
        artifacts[archive.name] = digest(archive)
    scripts = ['packaged-history.sh', 'packaged_summary.py', 'packaged-control-title.cjs',
               'fixture.cjs', 'native/driver-fixtures.cjs',
               'resident-plugins.cjs', 'settings-plugins.cjs', 'cross-device/workflow-fixture.cjs',
               'cross-device/vessel-fixture.cjs', 'cross-device/message-fixture.cjs',
               'cross-device/message-driver.cjs', 'cross-device/message-worker.cjs']
    scripts.extend(f'packaged-{name}.cjs' for name in ('history', 'vessel', 'messages', 'workflow', 'control', 'pair', 'management', 'catalog'))
    tests = {'tests/' + name: digest(ROOT / 'tests' / name) for name in sorted(scripts)}
    return dict(version=version, environment='Ubuntu x86_64, Xvfb, bwrap, synthetic profiles',
                artifactsSha256=artifacts, testsSha256=tests)


def idle_samples(samples):
    require(isinstance(samples, list) and len(samples) == 14, 'Incomplete idle run')
    for i, row in enumerate(samples):
        require(isinstance(row, dict) and set(row) ==
                {'seconds', 'processes', 'rssSumMiB', 'cpuSeconds', 'loaded'}, 'Unexpected idle fields')
        require(type(row['processes']) is int and row['processes'] > 0 and
                all(type(row[k]) in (int, float) and math.isfinite(row[k]) and row[k] >= 0
                    for k in ('seconds', 'rssSumMiB', 'cpuSeconds')) and row['rssSumMiB'] > 0 and
                abs(row['seconds'] - 10 * i) < 5, 'Invalid idle timing or measurements')
        loaded = row['loaded']
        require(isinstance(loaded, list) and all(isinstance(s, str) and s in PLUGIN_IDS for s in loaded)
                and loaded == sorted(set(loaded)), 'Unexpected idle plugin')
    require('bridge-codex' in samples[0]['loaded'] and 'bridge-codex' not in samples[-1]['loaded'],
            'On-demand worker did not retire')
    return samples


ROLLBACK = {
    'rollback-0510': ('0.5.10', '1a38d8fedfd8de349d0d3b3b7089a6749dd8530630865e0878442371dae256c5'),
    'rollback-095': ('0.9.5', 'fe725e5ea9fbbda4d2f99ac4efca2f34af5bc7bbeb82157d32d5a3d161a49715'),
    'rollback-099': ('0.9.9', '03b455599a97de7d083007713b0782dde9d87f823337d7f43eb286336902b1be'),
}


def expected_roundtrip(build, case='rollback-099'):
    before, prior = ROLLBACK[case]
    current = build['artifactsSha256']['linux/app.asar']
    versions = [('app', before, prior), ('reopen', build['version'], current),
                ('rollback', before, prior), ('forward', build['version'], current)]
    return [dict(phase=p, version=v, artifact=h) for p, v, h in versions]


PAIRED = {'control-pair', 'control-direct'}
TITLES = {key: ['en', 'zh-CN'] * (2 if key in PAIRED else 1) for key in ('control', *sorted(PAIRED))}


def input_pause(case, data):
    numeric = {'frozenMs', 'whilePaused', 'keyPress', 'keyRelease'}
    require(isinstance(data, dict) and set(data) == numeric | {'case'} and data['case'] == case and
            all(type(data[key]) is int for key in numeric) and data['frozenMs'] >= 1000 and
            data['whilePaused'] == 0 and data['keyPress'] == data['keyRelease'] == 1,
            'Invalid viewer freeze or rearm evidence')
    return data


def receipt(folder, case, build):
    # Never retain output, prompts, credentials, paths, or arbitrary IPC payloads.
    require(case in CASES and (folder / 'results/scenario').read_text().strip() == case,
            'Wrong desktop scenario')
    lines = (folder / 'test.log').read_bytes().splitlines()
    markers = [line for line in lines if line.startswith(b'CRUSH_QA_OK')]
    require(len(markers) == 1 and markers[0].startswith(f'CRUSH_QA_OK {case} '.encode()) and
            not any(line.startswith(b'qa-issue') for line in lines), 'Incomplete or conflicting outcome')
    if case in ('settings', 'settings-context', 'settings-plugins'):
        data = json.loads((folder / 'results' / (case + '.json')).read_bytes())
        require(data['version'] == build['version'] and data['artifact'] == build['artifactsSha256']['linux/app.asar'],
                'Settings observations from another desktop')
    item = dict(case=case, build=build)
    if case in TITLES:
        evidence = [line for line in lines if line.startswith(b'qa-control-title')]
        require(evidence == [f'qa-control-title {lang}'.encode() for lang in TITLES[case]],
                'Missing or conflicting title observations')
        item['titles'] = TITLES[case].copy()
    if case in PAIRED:
        item['inputPause'] = input_pause(case, json.loads((folder / 'results/input-pause.json').read_bytes()))
    if case in ROLLBACK:
        boots = json.loads((folder / 'results/roundtrip.json').read_bytes())
        require(boots == expected_roundtrip(build, case), 'Unexpected application or sequence in rollback')
        calls = json.loads((folder / 'results/calls.json').read_bytes())
        require(isinstance(calls, list) and calls and all(
            isinstance(row, dict) and isinstance(row.get('key'), str) and
            row['key'] not in ('turn/start', 'thread/start', 'thread/resume') for row in calls),
            'Missing call history or unexpected native launch')
        item['roundtrip'] = boots
        if case == 'rollback-0510':
            schemas = json.loads((folder / 'results/schemas.json').read_bytes())
            require(schemas == [177, 179, 177, 179], 'Invalid migration or isolated restore')
            item['schemas'] = schemas
    if case == 'idle':
        item['idleSamples'] = idle_samples(json.loads((folder / 'results/idle.json').read_bytes()))
    return item


def aggregate(build, receipts):
    observed = set()
    rollbacks = {}
    pauses = {}
    titles = {}
    for item in receipts:
        case = item['case']
        require(case in CASES and case not in observed and item['build'] == build,
                'Unknown, duplicate or mixed desktop results')
        observed.add(case)
        if case in TITLES:
            require(item.get('titles') == TITLES[case], 'Invalid control title evidence')
            titles[case] = item['titles']
        if case in PAIRED:
            pauses[case] = input_pause(case, item.get('inputPause'))
        if case in ROLLBACK:
            require(item.get('roundtrip') == expected_roundtrip(build, case), 'Missing or invalid rollback evidence')
            rollbacks[case] = dict(boots=item['roundtrip'])
            if case == 'rollback-0510':
                require(item.get('schemas') == [177, 179, 177, 179], 'Missing pre-upgrade snapshot evidence')
                rollbacks[case]['schemas'] = item['schemas']
        if case == 'idle':
            samples = idle_samples(item['idleSamples'])
    require(observed == set(CASES) and len(observed) == len(CASES), 'Incomplete desktop coverage')
    return dict(**build, passed=len(observed), passedByArea=AREAS, idleSamples=samples,
                rollbacks=rollbacks, inputPause=pauses, titles=titles)


def run_case(case, target, build):
    path = target / (case + '.json')
    require(not path.exists(), 'Use a fresh result file')
    result = subprocess.run(['bash', str(ROOT / 'tests/packaged-history.sh'), case], cwd=ROOT,
                            stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
    prefix = b'Fixture results: '
    folders = [Path(os.fsdecode(line[len(prefix):])) for line in result.stdout.splitlines() if line.startswith(prefix)]
    require(len(folders) == 1 and folders[0].resolve().parent == (ROOT / '.work/qa').resolve() and
            re.fullmatch(r'desktop\.[a-zA-Z0-9]+', folders[0].name), 'Missing isolated fixture')
    print(case, folders[0].name, flush=True)
    result.check_returncode()
    item = receipt(folders[0], case, build)
    require(inputs() == build, 'Build changed during the desktop test')
    with path.open('x', encoding='utf-8') as out:
        json.dump(item, out, ensure_ascii=False, sort_keys=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('directory', type=Path, help='Dedicated local directory for sanitized receipts')
    parser.add_argument('--run', choices=CASES, nargs='+', help='Run tests and exclusively create each receipt')
    args = parser.parse_args()
    build = inputs()
    if args.run:
        args.directory.mkdir(exist_ok=True, parents=True)
        failed = []
        for case in args.run:
            try:
                run_case(case, args.directory, build)
            except (ValueError, OSError, subprocess.CalledProcessError) as exc:
                failed.append(case)
                print(case, type(exc).__name__, file=sys.stderr, flush=True)
        require(not failed, 'Failed desktop scenarios: ' + ', '.join(failed))
    else:
        records = (json.loads(p.read_bytes()) for p in sorted(args.directory.glob('*.json')))
        print(json.dumps(aggregate(build, records), ensure_ascii=False, indent=2, allow_nan=False))


if __name__ == '__main__':
    main()
