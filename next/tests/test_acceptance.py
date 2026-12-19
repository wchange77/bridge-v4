"""Counterexamples for the candidate evidence cross-check."""
from copy import deepcopy
import hashlib
import unittest

import acceptance as gate


class Acceptance(unittest.TestCase):
    def test_historical_verifier_does_not_follow_live_reports(self):
        self.assertEqual(gate.VERSION, '1.0.0')
        self.assertEqual(gate.STEM, '2026-12-18-crush-100')
        for name, _ in gate.MATRICES.values():
            self.assertTrue(name.startswith(gate.STEM + '-'))
        if gate.matrix.release() != gate.VERSION:
            with self.assertRaisesRegex(ValueError, 'Unexpected candidate'):
                gate.build(False)

    def test_missing_duplicate_or_merged_ledger_entries(self):
        with (gate.REPORTS / 'fusion-acceptance.md').open(encoding='utf8') as f:
            text = f.read()
        gate.ledger(text)
        self.assertEqual(sum(map(len, gate.CAPABILITIES.values())), 27)
        self.assertEqual(len(gate.ADVERSARIAL), 16)
        for source in ('| GUGU | 持久身份 |', '| Pontia | 话题 |', '| 物理手机 |', '| 真实模型 |'):
            line, = [row for row in text.splitlines() if row.startswith(source)]
            for altered in (text.replace(line, ''), text + '\n' + line, text.replace(line, line[:-4] + '||')):
                with self.subTest(source=source), self.assertRaises(ValueError):
                    gate.ledger(altered)

    def test_desktop_evidence_only_covers_reviewed_comment_removal(self):
        build = {'viteEntries': 1547, 'viteSha256': gate.VITE, 'matchedPlatforms': ['linux', 'mac', 'win']}
        source = {**build, 'tree': gate.SOURCE_TREE, 'patchSha256': '707d9dcbe983f9f5973ca64061abc27efe08e4cfccc875f2dac1ff83a56f3c8c',
                  'focused': {'files': 5, 'pass': 60, 'fail': 0},
                  'testedSource': {**build, 'tree': gate.TEST_TREE,
                                   'patchSha256': 'b792409fe0e28835d9edd857c5b2f1d698aee0b81448c3e2749b199874e8e72a',
                                   'removedComments': dict(zip(gate.REMOVED, (2, 1)))}}
        suites = {'tree': gate.TEST_TREE, 'version': gate.VERSION}
        electron = {'tree': gate.TEST_TREE}
        gate.check_transition(source, suites, electron)
        for change in (lambda s, t, e: s.update(tree=gate.TEST_TREE), lambda s, t, e: e.update(tree=gate.SOURCE_TREE),
                       lambda s, t, e: t.update(tree=gate.SOURCE_TREE),
                       lambda s, t, e: s['testedSource'].update(viteSha256='0' * 64),
                       lambda s, t, e: s['testedSource']['removedComments'].popitem(),
                       lambda s, t, e: s.update(patchSha256='0' * 64),
                       lambda s, t, e: s['focused'].update(fail=1),
                       lambda s, t, e: s.update(matchedPlatforms=['linux', 'mac'])):
            copied = deepcopy((source, suites, electron))
            change(*copied)
            with self.assertRaises(ValueError):
                gate.check_transition(*copied)

    def test_each_foreign_build_is_checked_separately(self):
        from pathlib import Path
        from tempfile import TemporaryDirectory

        with TemporaryDirectory() as temp:
            work = Path(temp)
            paths = ['build-100/mac-shell/舰桥.app/Contents/Resources/app.asar',
                     'build-100/win-shell/resources/app.asar', 'ship/crush-1.0.0-macos-arm64-unsigned.tar.gz',
                     'ship/crush-1.0.0-windows-x64-unsigned.zip']
            for rel in paths:
                target = work / rel
                target.parent.mkdir(parents=True, exist_ok=True)
                target.write_bytes(rel.encode())
            original = gate.foreign_artifacts(work)
            self.assertEqual(len(set(original.values())), 4)
            for rel in paths:
                with self.subTest(rel=rel):
                    (work / rel).write_bytes(b'other package')
                    self.assertNotEqual(gate.foreign_artifacts(work), original)
                    (work / rel).write_bytes(rel.encode())
            (work / paths[0]).unlink()
            with self.assertRaises(ValueError):
                gate.foreign_artifacts(work)

    def test_input_list_is_checked_before_opening_any_supplied_path(self):
        rows = (gate.REPORTS / gate.INPUTS).read_text(encoding='utf8').splitlines()
        self.assertEqual(len(gate.input_names(rows)), 612)
        for altered in (rows[:-1], [rows[-1], *rows[1:]], list(reversed(rows)),
                        ['f' * 64 + '  next/../unrelated', *rows[1:]], ['x' * 64 + rows[0][64:], *rows[1:]]):
            with self.assertRaises(ValueError):
                gate.input_names(altered)

    def test_package_evidence_cannot_merge_plugins_or_bypass_the_service_digest(self):
        import json
        data = json.loads((gate.REPORTS / f'{gate.STEM}-compatibility.json').read_bytes())
        good = data['rebuild']
        artifacts = data['artifactsSha256']
        gate.check_packages(good, artifacts)
        for change in (lambda x: x['archives'].pop('optional/crush-pi-1.0.0.crush'),
                       lambda x: x['archives'].update({'crush-runtime-1.0.0.zip':'0'*64}),
                       lambda x: x.update(files=1), lambda x: x.update(inventorySha256='')):
            case = deepcopy(good)
            change(case)
            with self.assertRaises(ValueError):
                gate.check_packages(case, artifacts)

    def test_incremental_selection_is_bound_to_source_and_native_results(self):
        import json
        plan = json.loads((gate.REPORTS / f'{gate.STEM}-plan.json').read_bytes())
        native = json.loads((gate.REPORTS / f'{gate.STEM}-compatibility.json').read_bytes())['nativePage']
        gate.check_incremental(plan, native)
        for change in (lambda p, n: p.update(tree=gate.TEST_TREE),
                       lambda p, n: p['coverage'].update(base='0.9.5'),
                       lambda p, n: p['variants'][0].update(id='changed'),
                       lambda p, n: p['coverage'].update(uncovered=['missed.tsx']),
                       lambda p, n: n.update(tree=gate.TEST_TREE),
                       lambda p, n: n.update(passed=1)):
            case = deepcopy((plan, native))
            change(*case)
            with self.assertRaises(ValueError):
                gate.check_incremental(*case)

    def test_partial_or_repeated_runs_cannot_look_complete(self):
        initial = {'pass': 9112, 'fail': 6, 'skipped': 70, 'todo': 0, 'cancelled': 0, 'tests': 9188}
        repeat = {'pass': 61, 'fail': 0, 'skipped': 1, 'todo': 0, 'cancelled': 0, 'tests': 62}
        host = {'pass': 9118, 'fail': 0, 'skipped': 70, 'firstRun': initial,
                'focusedRerun': repeat, 'overlapExcluded': 55}
        gate.check_host(host)
        timed_out = deepcopy(host)
        timed_out['firstRun'].update(fail=5, cancelled=1)
        gate.check_host(timed_out)
        timed_out['focusedRerun'].update({'pass': 60, 'cancelled': 1})
        with self.assertRaises(ValueError):
            gate.check_host(timed_out)
        for change in (lambda x: x.update(overlapExcluded=0), lambda x: x.update({'pass': 9173}),
                       lambda x: x['focusedRerun'].update(fail=1), lambda x: x['firstRun'].update(cancelled=1),
                       lambda x: x['firstRun'].update(tests=10), lambda x: x.update(skipped=0)):
            case = deepcopy(host)
            change(case)
            with self.assertRaises(ValueError):
                gate.check_host(case)

    def test_device_roles_and_each_probe_required(self):
        d = {'runtimePath': ['0.9.9', '1.0.0', '0.9.9', '1.0.0'],
             'probeSha256': {name: 'a' * 64 for name in ('core', 'upgrade', 'history', 'approval', 'archive')},
             'systems': []}
        roles = (('ubuntu','linux'), ('mac','darwin'), ('desktop','win32'), ('laptop','win32'))
        for i, (role, platform) in enumerate(roles):
            d['systems'].append({'role':role, 'os': platform, 'markerSha256': {
                name: hashlib.sha256((name+str(i)).encode()).hexdigest()
                for name in d['probeSha256'] if name != 'archive' or platform == 'win32'}})
        self.assertIn('device/upgrade', gate.check_devices(d))
        for change in (lambda x: x['systems'].pop(), lambda x: x['systems'][0].update(os='win32'),
                       lambda x: x['systems'][2].update(role='laptop'),
                       lambda x: x['systems'][1]['markerSha256'].pop('history'),
                       lambda x: x['systems'][2]['markerSha256'].pop('archive'),
                       lambda x: x['systems'][3].update(markerSha256=x['systems'][2]['markerSha256']),
                       lambda x: x['runtimePath'].pop(), lambda x: x['probeSha256'].update(core='')):
            broken = deepcopy(d)
            change(broken)
            with self.assertRaises(ValueError):
                gate.check_devices(broken)

    def test_workflow_count_is_per_path_and_never_the_whole_group_repeated(self):
        artifacts = {'linux/bridge': 'a' * 64, 'crush-workflow-1.0.0.zip': 'b' * 64}
        original = [{'舰艇 SHA256': 'a' * 64, '工作流包 SHA256': 'b' * 64, '实测回执数': x}
                    for x in ['1', '2', '2'] * 8]
        gate.check_matrix_binding('workflow', original, artifacts)
        for field, value in (('舰艇 SHA256', 'c' * 64), ('工作流包 SHA256', 'a' * 64),
                             ('实测回执数', '5'), ('实测回执数', '0')):
            rows = deepcopy(original)
            rows[0][field] = value
            with self.assertRaises(ValueError):
                gate.check_matrix_binding('workflow', rows, artifacts)
        with self.assertRaises(ValueError):
            gate.check_matrix_binding('workflow', original[:23], artifacts)

    def test_three_participant_receipt_cannot_be_reassigned_to_another_path(self):
        artifacts = {'linux/bridge': 'a' * 64, 'crush-workflow-1.0.0.zip': 'b' * 64}
        rows = [{'舰艇 SHA256': 'a' * 64, '工作流包 SHA256': 'b' * 64, '实测回执数': x}
                for x in ['0', '3', '2'] * 8]
        with self.assertRaises(ValueError):
            gate.check_matrix_binding('workflow', rows, artifacts)

    def test_no_duplicate_json_keys_even_if_last_value_looks_good(self):
        with self.assertRaises(ValueError):
            gate.unique([('failed', 3), ('failed', 0)])


if __name__ == '__main__':
    unittest.main()
