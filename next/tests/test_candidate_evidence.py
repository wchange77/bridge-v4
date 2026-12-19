"""Release checks pin all device clients to the bytes built in this project."""
import json
import tempfile
from zipfile import ZipFile
import unittest
from pathlib import Path
from unittest.mock import patch

import check_matrix as matrix


class CandidateEvidence(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.output = self.root / 'out'
        self.output.mkdir()
        self.client = self.root / 'supplied.zip'
        self.client.write_bytes(b'previous')
        self.vessel = self.root / 'bridge'
        self.vessel.write_bytes(b'server')
        for product in ('vessel', 'messages', 'control', 'workflow'):
            self.write_package(product)
        (self.root / 'cindy').mkdir()
        self.versions = self.root / 'cindy/version.json'
        self.versions.write_text(json.dumps({'desktop': '1.0.2', 'agents': '1.0.0'}))
        for target in (patch.object(matrix, 'ROOT', self.root), patch.object(matrix, 'REPORTS', self.root)):
            target.start()
            self.addCleanup(target.stop)

    def test_independent_service_release_does_not_follow_desktop_patch_number(self):
        self.assertEqual(matrix.release(), '1.0.2')
        expected = self.output / 'crush-vessel-1.0.0.zip'
        self.assertEqual(matrix.candidate_path('vessel'), expected)
        self.assertEqual(matrix.candidate_digest('vessel', expected), matrix.digest(expected))
        self.write_package('vessel', '1.0.2')
        with self.assertRaisesRegex(ValueError, 'candidate'):
            matrix.candidate_digest('vessel', expected)

    def test_invalid_service_release_is_rejected_before_selecting_an_archive(self):
        for value in ('', None, '../out', '1.0', True, '1.0.0/next'):
            with self.subTest(value=value):
                self.versions.write_text(json.dumps({'desktop': '1.0.2', 'agents': value}))
                with self.assertRaisesRegex(ValueError, 'service version'):
                    matrix.candidate_path('vessel')

    def write_package(self, product, version='1.0.0'):
        target = self.output / f'crush-{product}-1.0.0.zip'
        with ZipFile(target, 'w') as bundle:
            bundle.writestr('adapters/builtins.json', json.dumps({'version':version}))
            for name in sorted({'runtime', 'vessel', product}):
                bundle.writestr(name + '.cjs', product)
        return target

    def test_rejects_old_or_wrong_component_even_when_it_replaces_the_local_output(self):
        target = self.write_package('messages', '0.9.0')
        wrong = self.write_package('workflow')
        for payload in (target.read_bytes(), wrong.read_bytes(), b'corrupt'):
            with self.subTest(size=len(payload)), self.assertRaisesRegex(ValueError, 'candidate'):
                target.write_bytes(payload)
                matrix.candidate_digest('messages', target)

    def test_rejects_renamed_archives_before_gathering_fixtures(self):
        for reader in (matrix.task_hashes, matrix.control_hashes, matrix.message_hashes, matrix.workflow_hashes):
            with self.subTest(reader=reader.__name__), patch.object(matrix.subprocess, 'run') as run:
                with self.assertRaisesRegex(ValueError, 'candidate'):
                    reader(self.client, self.vessel)
                run.assert_not_called()

    def test_compares_contents_and_component_even_for_external_archive(self):
        self.client.write_bytes((self.output / 'crush-messages-1.0.0.zip').read_bytes())
        self.assertEqual(matrix.candidate_digest('messages', self.client), matrix.digest(self.client))
        with self.assertRaisesRegex(ValueError, 'candidate'):
            matrix.candidate_digest('vessel', self.client)
        self.versions.write_text(json.dumps({'desktop': '1.0.2', 'agents': '0.9.0'}))
        with self.assertRaisesRegex(ValueError, 'candidate'):
            matrix.candidate_digest('messages', self.client)

    def test_predecessor_reports_belong_to_the_last_supported_desktop(self):
        versions = sorted((tuple(map(int, v.split('.'))) for v in matrix.SUPPLEMENTAL_NOTES))
        current = tuple(map(int, matrix.release().split('.')))
        prior = max(v for v in versions if v < current)
        marker = '-crush-' + ''.join(map(str, prior)) + '-'
        for report in (matrix.PREVIOUS_TASK_REPORT, matrix.PREVIOUS_PARTITION_REPORT, matrix.PREVIOUS_CONTROL_REPORT):
            with self.subTest(report=report):
                self.assertIn(marker, report)

    def test_release_refuses_partial_or_only_historical_paths(self):
        for report in (matrix.PREVIOUS_TASK_REPORT, matrix.PREVIOUS_PARTITION_REPORT, matrix.PREVIOUS_CONTROL_REPORT):
            (self.root / report).write_bytes(b'old')
        for report in (matrix.TASK_REPORT, matrix.PARTITION_REPORT, matrix.MESSAGE_REPORT,
                       matrix.CONTROL_REPORT, matrix.WORKFLOW_REPORT):
            with self.subTest(missing=report), self.assertRaisesRegex(ValueError, 'Incomplete'):
                matrix.verify_candidate(self.vessel)
            (self.root / report).write_bytes(b'data')

    def test_release_rechecks_all_artifacts_through_one_binary(self):
        with patch.object(matrix, 'check_partitions') as faults, patch.object(matrix, 'check_messages') as messages, \
             patch.object(matrix, 'check_control') as control, patch.object(matrix, 'check_workflows') as workflows, \
             patch.object(matrix, 'verify_matrix') as matrix_check:
            for report in (matrix.TASK_REPORT, matrix.PARTITION_REPORT, matrix.MESSAGE_REPORT,
                           matrix.CONTROL_REPORT, matrix.WORKFLOW_REPORT):
                (self.root / report).write_bytes(b'data')
            matrix.verify_candidate(self.vessel)
            matrix_check.assert_called_once_with()
            for product, report, check in (('vessel',matrix.PARTITION_REPORT,faults), ('messages',matrix.MESSAGE_REPORT,messages),
                                           ('control',matrix.CONTROL_REPORT,control), ('workflow',matrix.WORKFLOW_REPORT,workflows)):
                check.assert_called_once_with(self.root / report,self.output / f'crush-{product}-1.0.0.zip',self.vessel)
