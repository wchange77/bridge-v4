"""Retain one immutable, fully bound four-device workflow report per release."""
import csv
import io
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

import check_matrix as matrix


class WorkflowEvidence(unittest.TestCase):
    def setUp(self):
        area = tempfile.TemporaryDirectory()
        self.addCleanup(area.cleanup)
        self.path = Path(area.name) / 'new.tsv'
        self.saved = self.path.parent / matrix.WORKFLOW_REPORT
        self.hashes = tuple(ch*64 for ch in '12345678')
        self.items = []
        devices = matrix.DEVICES
        for source, name in enumerate(devices):
            for network in matrix.PATHS:
                for offset in (1, 2, 3):
                    other = devices[(source+offset) % len(devices)]
                    self.items.append([name, other, network, '22.22.3', '22.22.3',
                                       '执行' if offset == 1 else '验证', matrix.WORKFLOW_HEAD,
                                       '2', '1', '1', '1', '1', '1', '1' if offset == 1 else '0',
                                       '1' if offset == 1 else '2', '1200', *self.hashes])
        for change in (patch.object(matrix,'REPORTS',self.path.parent),
                       patch.object(matrix,'workflow_hashes',return_value=self.hashes),
                       patch.object(matrix,'release',return_value='1.0.0')):
            change.start()
            self.addCleanup(change.stop)

    def encoded(self):
        buf = io.StringIO()
        out = csv.writer(buf, delimiter='\t', lineterminator='\n')
        out.writerow(matrix.WORKFLOW_HEADER)
        out.writerows(self.items)
        return buf.getvalue().encode()

    def record(self, raw=None):
        self.path.write_bytes(raw if raw is not None else self.encoded())
        matrix.check_workflows(self.path, Path('client'), Path('vessel'), record=True)

    def test_independent_and_immutable(self):
        self.record()
        self.record()
        self.assertEqual(self.saved.read_bytes(), self.encoded())
        self.assertFalse((self.path.parent/'device-matrix.tsv').exists())
        for row in self.items:
            row[15] = '2500'
        with self.assertRaises(ValueError):
            self.record()
        self.assertNotEqual(self.saved.read_bytes(), self.encoded())

    def test_identity_rotation_receipts_and_digests(self):
        for i, field in enumerate(matrix.WORKFLOW_HEADER):
            with self.subTest(field=field):
                old = self.items[0][i]
                self.items[0][i] = {0:'station-a', 1:'Ubuntu', 2:'loopback', 3:'21.1.0', 4:'24.0.1',
                                    5:'验证', 6:'b'*40, 7:'3',14:'2',15:'1201'}.get(i,'0' if i < 16 else 'f'*64)
                with self.assertRaises(ValueError):
                    self.record()
                self.items[0][i] = old
        self.assertFalse(self.saved.exists())

    def test_noncanonical_reports_missing_group_and_duplicate(self):
        raw = self.encoded()
        lines = raw.splitlines(keepends=True)
        for invalid in (raw[:-1], raw.replace(b'\n', b'\r\n'), raw+b'privacy\n', b'x'*32769,
                        b''.join(lines[:-3]), b''.join(lines[:-1]+lines[1:2])):
            with self.assertRaises(ValueError):
                self.record(invalid)
        self.assertFalse(self.saved.exists())
