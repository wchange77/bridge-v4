"""Exercise the release evidence collector without any desktop or user profile."""
from copy import deepcopy
import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch
from zipfile import ZipFile

import packaged_summary as qa


class DesktopEvidence(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.folder = Path(tmp.name)
        self.results = self.folder / 'results'
        self.results.mkdir()
        self.build = dict(version='1.0.0', artifactsSha256={'linux/app.asar': 'b' * 64},
                          testsSha256={'sample': 'c' * 64})
        self.samples = [dict(seconds=i * 10, processes=9, rssSumMiB=1050, cpuSeconds=3.6,
                             loaded=['bridge-codex', 'crush-net-kit'] if i < 12 else ['crush-net-kit'])
                        for i in range(14)]
        self.rows = [dict(case=case, build=deepcopy(self.build)) for case in qa.CASES]
        for row in self.rows:
            if row['case'].startswith('control'):
                row['titles'] = ['en', 'zh-CN'] * (1 if row['case'] == 'control' else 2)
            if row['case'] in ('control-pair', 'control-direct'):
                row['inputPause'] = dict(case=row['case'], frozenMs=1150, whilePaused=0, keyPress=1, keyRelease=1)
            if row['case'] in qa.ROLLBACK:
                row['roundtrip'] = qa.expected_roundtrip(self.build, row['case'])
            if row['case'] == 'rollback-0510':
                row['schemas'] = [177, 179, 177, 179]
        next(row for row in self.rows if row['case'] == 'idle')['idleSamples'] = self.samples

    def test_desktop_patch_uses_independently_versioned_services(self):
        (self.folder / 'cindy').mkdir()
        version = self.folder / 'cindy/version.json'
        version.write_text(json.dumps(dict(desktop='1.0.2', agents='1.0.0')))
        with patch.object(qa, 'ROOT', self.folder), patch.object(qa, 'check_bundle') as bundles, \
                patch.object(qa, 'digest', return_value='a' * 64) as hashes, \
                patch.dict(qa.os.environ, CRUSH_QA_VESSEL='vessel'):
            result = qa.inputs()
            self.assertEqual(result['version'], '1.0.2')
            self.assertIn('bridge_1.0.2_amd64.deb', result['artifactsSha256'])
            hashes.assert_any_call(self.folder / '.work/build-100/linux-shell/resources/app.asar')
            self.assertEqual(bundles.call_count, 6)
            for name in ('control', 'messages', 'orca', 'runtime', 'vessel', 'workflow'):
                archive = f'crush-{name}-1.0.0.zip'
                self.assertIn(archive, result['artifactsSha256'])
                bundles.assert_any_call(self.folder / 'out' / f'{name}-1.0.0', self.folder / 'out' / archive)
            for key in ('desktop', 'agents'):
                for bad in (None, '1.0.1-beta', '../tmp'):
                    version.write_text(json.dumps(dict(dict(desktop='1.0.2', agents='1.0.0'), **{key: bad})))
                    with self.assertRaises(ValueError):
                        qa.inputs()

    def test_only_complete_disjoint_results_from_one_build(self):
        data = qa.aggregate(self.build, reversed(self.rows))
        self.assertEqual(data['passed'], 44)
        self.assertIn('logout-zero', data['passedByArea']['本机对话和引擎'])
        self.assertIn('upgrade-099', data['passedByArea']['升级和恢复'])
        with self.assertRaises(ValueError):
            qa.aggregate(self.build, (r for r in self.rows if r['case'] != 'upgrade-099'))
        self.assertIn('workflow', data['passedByArea']['工程协作'])
        for invalid in (self.rows[:-1], self.rows + self.rows[:1], self.rows[1:] + self.rows[1:2]):
            with self.assertRaises(ValueError):
                qa.aggregate(self.build, invalid)
        for item in ('testsSha256', 'artifactsSha256'):
            changed = deepcopy(self.rows)
            changed[-1]['build'][item] = {}
            with self.assertRaises(ValueError):
                qa.aggregate(self.build, changed)

    def test_rollback_requires_both_binaries_in_order_and_no_native_launch(self):
        case = 'rollback-099'
        (self.results / 'scenario').write_text(case)
        (self.folder / 'test.log').write_text('CRUSH_QA_OK rollback-099 retained conversation\n')
        prior = '03b455599a97de7d083007713b0782dde9d87f823337d7f43eb286336902b1be'
        boots = [dict(phase=phase, version=version, artifact=digest) for phase, version, digest in (
            ('app', '0.9.9', prior), ('reopen', '1.0.0', 'b' * 64),
            ('rollback', '0.9.9', prior), ('forward', '1.0.0', 'b' * 64))]
        track = self.results / 'roundtrip.json'
        calls = self.results / 'calls.json'
        calls.write_text('[]')
        for rows in [boots[:-1], list(reversed(boots)), boots[:3] + [dict(boots[3], artifact='a' * 64)]]:
            track.write_text(json.dumps(rows))
            with self.assertRaises(ValueError):
                qa.receipt(self.folder, case, self.build)
        track.write_text(json.dumps(boots))
        for invalid in [None, {}, [], [None], [dict(key='thread/resume')], [dict(key='turn/start')]]:
            calls.write_text(json.dumps(invalid))
            with self.assertRaises(ValueError):
                qa.receipt(self.folder, case, self.build)
        calls.write_text(json.dumps([dict(key='login status', valid=True)]))
        item = qa.receipt(self.folder, case, self.build)
        self.assertEqual(item['roundtrip'], boots)
        invalid = deepcopy(self.rows)
        next(row for row in invalid if row['case'] == case).pop('roundtrip')
        with self.assertRaises(ValueError):
            qa.aggregate(self.build, invalid)

    def test_stable_requires_the_earlier_schema_and_distinct_binaries(self):
        expected = qa.aggregate(self.build, self.rows)['rollbacks']
        self.assertEqual(expected['rollback-0510']['schemas'], [177, 179, 177, 179])
        self.assertEqual(expected['rollback-0510']['boots'][2]['version'], '0.5.10')
        for key, value in [('schemas', None), ('schemas', [177, 179, 179, 179]),
                           ('roundtrip', expected['rollback-099']['boots'])]:
            rows = deepcopy(self.rows)
            next(r for r in rows if r['case'] == 'rollback-0510')[key] = value
            with self.assertRaises(ValueError):
                qa.aggregate(self.build, rows)

    def test_control_titles_require_both_languages_on_each_page(self):
        for case in ('control', 'control-pair', 'control-direct'):
            (self.results / 'scenario').write_text(case)
            bad = deepcopy(self.rows)
            next(r for r in bad if r['case'] == case)['titles'].pop()
            with self.assertRaises(ValueError):
                qa.aggregate(self.build, bad)
            for proof in ('', 'qa-control-title en\n', 'qa-control-title zh-CN\nqa-control-title en\n'):
                (self.folder / 'test.log').write_text(proof + 'CRUSH_QA_OK ' + case + ' ok\n')
                with self.assertRaisesRegex(ValueError, 'title'):
                    qa.receipt(self.folder, case, self.build)
        self.assertEqual(len(qa.aggregate(self.build, self.rows)['titles']), 3)

    def test_pause_requires_fresh_measured_evidence_and_exactly_one_rearmed_key(self):
        case = 'control-direct'
        good = next(row for row in self.rows if row['case'] == case)['inputPause']
        (self.results / 'scenario').write_text(case)
        (self.folder / 'test.log').write_text('qa-control-title en\nqa-control-title zh-CN\n' * 2 +
                                             'CRUSH_QA_OK control-direct pair\n')
        path = self.results / 'input-pause.json'
        for key, value in [('case', 'control-pair'), ('frozenMs', 999), ('whilePaused', 1),
                           ('keyPress', 2), ('keyRelease', 0), ('keyPress', True), ('unwanted', 'discard')]:
            invalid = dict(good, **{key: value})
            path.write_text(json.dumps(invalid))
            with self.assertRaises(ValueError):
                qa.receipt(self.folder, case, self.build)
            rows = deepcopy(self.rows)
            next(row for row in rows if row['case'] == case)['inputPause'] = invalid
            with self.assertRaises(ValueError):
                qa.aggregate(self.build, rows)
        rows = deepcopy(self.rows)
        next(row for row in rows if row['case'] == case).pop('inputPause')
        with self.assertRaises(ValueError):
            qa.aggregate(self.build, rows)
        path.write_text(json.dumps(good))
        self.assertEqual(qa.receipt(self.folder, case, self.build)['inputPause'], good)
        self.assertEqual(qa.aggregate(self.build, self.rows)['inputPause'][case], good)

    def test_scenario_and_unique_confirmation_without_logs(self):
        tag = 'CRUSH_QA_OK workflow sample-only\n'
        (self.results / 'scenario').write_text('workflow\n')
        log = self.folder / 'test.log'
        log.write_text('do not retain this\n' + tag)
        item = qa.receipt(self.folder, 'workflow', self.build)
        self.assertEqual(item, dict(build=self.build, case='workflow'))
        for invalid in ['', tag * 2, tag + 'qa-issue error\n', tag.replace('workflow', 'workflow-alt')]:
            log.write_text(invalid)
            with self.assertRaises(ValueError):
                qa.receipt(self.folder, 'workflow', self.build)
        log.write_text('CRUSH_QA_OK vessel example\n')
        with self.assertRaises(ValueError):
            qa.receipt(self.folder, 'vessel', self.build)

    def test_settings_must_identify_the_desktop(self):
        (self.results / 'scenario').write_text('settings\n')
        (self.folder / 'test.log').write_text('CRUSH_QA_OK settings verified\n')
        for version, digest in [('0.9.9', 'b' * 64), ('1.0.0', 'c' * 64)]:
            (self.results / 'settings.json').write_text(json.dumps(dict(version=version, artifact=digest)))
            with self.assertRaises(ValueError):
                qa.receipt(self.folder, 'settings', self.build)

    def test_telemetry_rejects_unexpected_data_or_missing_retirement(self):
        for fields in [dict(extra='user-value'), dict(processes=True), dict(seconds=0),
                       dict(loaded=['unknown']), dict(loaded=['bridge-codex']), dict(cpuSeconds=float('nan'))]:
            samples = deepcopy(self.samples)
            samples[-1].update(fields)
            with self.assertRaises(ValueError):
                qa.idle_samples(samples)
        with self.assertRaises(ValueError):
            qa.idle_samples(self.samples[:-1])

    def test_checked_directory_must_match_the_released_zip(self):
        archive = self.folder / 'service.zip'
        with ZipFile(archive, 'x') as stored:
            stored.writestr('SHA256SUMS', b'fixture')
            stored.writestr('cli.cjs', b'sample')
        (self.results / 'SHA256SUMS').write_bytes(b'fixture')
        with self.assertRaises(ValueError):
            qa.check_bundle(self.results, archive)
        entry = self.results / 'cli.cjs'
        entry.write_bytes(b'sample')
        qa.check_bundle(self.results, archive)
        entry.write_bytes(b'edited')
        with self.assertRaises(ValueError):
            qa.check_bundle(self.results, archive)
        entry.write_bytes(b'sample')
        (self.results / 'extra').touch()
        with self.assertRaises(ValueError):
            qa.check_bundle(self.results, archive)
