"""Only a complete, isolated four-device run can be recorded as message evidence."""
import csv
import itertools
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

import check_matrix as m


class MessageEvidence(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.measured = self.root / 'observation.tsv'
        self.stored = self.root / m.MESSAGE_REPORT
        self.hashes = tuple(c * 64 for c in '0123456')
        self.rows = [[*pair, network, '22.13.0', '22.13.0', *m.MESSAGE_COUNTS, '8659', *self.hashes]
                     for network in m.PATHS for pair in itertools.permutations(m.DEVICES, 2)]
        for target in (patch.object(m, 'REPORTS', self.root), patch.object(m, 'release', return_value='1.0.0'),
                       patch.object(m, 'message_hashes', return_value=self.hashes)):
            target.start()
            self.addCleanup(target.stop)

    def record(self, rows, store=True):
        with self.measured.open('w', encoding='utf8', newline='') as f:
            writer = csv.writer(f, delimiter='\t', lineterminator='\n')
            writer.writerows([m.MESSAGE_HEADER, *rows])
        m.check_messages(self.measured, Path('client'), Path('bridge'), record=store)

    def test_record_once_without_changing_plan_or_prior_reports(self):
        plan = self.root / 'device-matrix.tsv'
        plan.write_bytes(b'unchanged')
        self.record(self.rows, False)
        self.assertFalse(self.stored.exists())
        self.record(self.rows)
        self.record(self.rows)
        self.assertEqual(self.stored.read_bytes(), self.measured.read_bytes())
        original = self.stored.read_bytes()
        self.rows[0][17] = '9000'
        with self.assertRaises(ValueError):
            self.record(self.rows)
        self.assertEqual(self.stored.read_bytes(), original)
        self.assertEqual(plan.read_bytes(), b'unchanged')
        self.assertFalse((self.root / m.TASK_REPORT).exists())

    def test_requires_complete_distinct_real_paths(self):
        for rows in (self.rows[:-1], [self.rows[1], *self.rows[1:]], [*self.rows, self.rows[0]],
                     [[*self.rows[0], 'secret'], *self.rows[1:]]):
            with self.assertRaises(ValueError):
                self.record(rows)
        self.assertFalse(self.stored.exists())

    def test_rejects_a_failed_step_or_build_mix_even_when_the_other_23_paths_pass(self):
        for col, value in [(0, 'fixture-a'), (1, self.rows[0][0]), (2, 'loopback'), (3, '22.12.9'),
                           (4, '23.1.0'), (17, '8659\n'), (17, '0'),
                           *[(i, '0') for i in range(5, 17)], *[(i, 'a' * 64) for i in range(18, 25)]]:
            row = self.rows[0].copy()
            row[col] = value
            with self.subTest(col=col), self.assertRaises(ValueError):
                self.record([row, *self.rows[1:]])
        self.assertFalse(self.stored.exists())

    def test_wrong_but_uniform_digests_and_extra_text_are_rejected(self):
        with self.assertRaises(ValueError):
            self.record([[*row[:-1], 'a' * 64] for row in self.rows])
        self.record(self.rows, False)
        self.measured.write_bytes(self.measured.read_bytes().replace(b'8659', b'"8659"', 1))
        with self.assertRaises(ValueError):
            m.read_messages(self.measured)
        self.assertFalse(self.stored.exists())
