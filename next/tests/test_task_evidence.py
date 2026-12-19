"""Four-device evidence cannot be synthesized from partial or unrelated runs."""
import csv
import hashlib
import io
import itertools
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

import check_matrix as m


class TaskEvidence(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.report = self.root / 'measured.tsv'
        self.plan = self.root / 'device-matrix.tsv'
        self.hashes = tuple(c * 64 for c in 'abcdef')
        self.rows = [[*pair, network, '22.13.1', '22.13.1', '2','2','1','1','2','1','3800',*self.hashes]
                     for network in m.PATHS for pair in itertools.permutations(m.DEVICES, 2)]
        with self.plan.open('x',encoding='utf8',newline='') as f:
            writer = csv.writer(f,delimiter='\t',lineterminator='\n')
            writer.writerow(['发起端','执行端','路径','业务','状态','验收条件','结果','证据或不适用原因'])
            for i, case in enumerate(m.cases()):
                writer.writerow([*case, *(['失败','原始的其他测试结果'] if i == 4 else ['待验证','待实测'])])
        self.initial = self.plan.read_bytes()
        for target in (patch.object(m,'REPORTS',self.root),patch.object(m,'release',return_value='1.0.0'),
                       patch.object(m,'task_hashes',return_value=self.hashes)):
            target.start()
            self.addCleanup(target.stop)

    def record(self, rows):
        buf = io.StringIO()
        writer = csv.writer(buf,delimiter='\t',lineterminator='\n')
        writer.writerows([m.TASK_HEADER,*rows])
        self.report.write_bytes(buf.getvalue().encode('utf8'))
        m.record_tasks(self.report, Path('client'), Path('vessel'))

    def test_exact_coverage_and_preserve_other_results(self):
        self.record(self.rows)
        tasks = m.rows('device-matrix.tsv')
        self.assertEqual(m.Counter(r['结果'] for r in tasks), {'通过':96,'待验证':191,'失败':1})
        self.assertEqual(tasks[4]['证据或不适用原因'],'原始的其他测试结果')
        self.assertTrue(all(('模拟 Codex' in r['证据或不适用原因']) == (r['业务']=='任务协作') for r in tasks))
        expected = self.plan.read_bytes()
        self.record(self.rows)
        self.assertEqual(self.plan.read_bytes(),expected)
        changed = self.rows[0].copy()
        changed[11] = '3456'
        with self.assertRaises(ValueError):
            self.record([changed,*self.rows[1:]])
        self.assertEqual(self.plan.read_bytes(),expected)

    def test_switch_archives_previous_matrix_and_rejects_conflicting_attribution(self):
        self.record(self.rows)
        older = self.root / m.PREVIOUS_TASK_REPORT
        (self.root / m.TASK_REPORT).rename(older)
        original = older.read_bytes()
        plan = self.plan.read_text(encoding='utf8')
        with self.assertRaises(ValueError):
            self.record(self.rows)
        self.assertFalse((self.root / m.TASK_REPORT).exists())
        self.plan.write_text(plan.replace(m.TASK_REPORT,m.PREVIOUS_TASK_REPORT),encoding='utf8')
        m.verify_matrix()
        self.record(self.rows)
        self.assertEqual(older.read_bytes(),original)
        self.assertEqual(self.plan.read_text(encoding='utf8'), plan)
        m.verify_matrix()

    def test_retest_requires_a_separate_unchanged_copy_of_the_original_evidence(self):
        self.record(self.rows)
        original = self.report.read_bytes()
        earlier = self.root/'earlier.tsv'
        earlier.write_bytes(original)
        latest = original.replace(b'3800',b'3812')
        self.report.write_bytes(latest)
        target = self.root / m.TASK_REPORT
        for missing in (self.report,target):
            with self.assertRaises(ValueError):
                m.record_tasks(self.report,Path('client'),Path('vessel'),missing)
            self.assertEqual(target.read_bytes(),original)
        m.record_tasks(self.report,Path('client'),Path('vessel'),earlier)
        self.assertEqual(target.read_bytes(),latest)
        self.assertEqual(earlier.read_bytes(),original)

    def test_stale_digest_or_changed_result_does_not_mark_any_pass(self):
        for index, invalid in [(0, 'Ubuntu\nUbuntu'), (1, 'Ubuntu'), (2,'Public'), (3,'22.10.0'),
                               (4,'22.18.0'), (11, '0'), (11, '1200 ms'),
                               *[(n,'0') for n in range(5,11)], *[(n,'0'*64) for n in range(12,18)]]:
            with self.subTest(index=index,invalid=invalid):
                row = self.rows[0].copy()
                row[index] = invalid
                with self.assertRaises(ValueError):
                    self.record([row,*self.rows[1:]])
                self.assertEqual(self.plan.read_bytes(), self.initial)
                self.assertFalse((self.root / m.TASK_REPORT).exists())

    def test_incomplete_duplicate_and_extra_data_are_rejected(self):
        for rows in (self.rows[:-1], [self.rows[1],*self.rows[1:]],
                     [[*self.rows[0],'extra'],*self.rows[1:]]):
            with self.assertRaises(ValueError):
                self.record(rows)
            self.assertEqual(self.plan.read_bytes(), self.initial)
            self.assertFalse((self.root / m.TASK_REPORT).exists())

    def test_misattributed_line_or_missing_status_is_caught_on_read(self):
        self.record(self.rows)
        saved = self.plan.read_text(encoding='utf8')
        for damaged in (saved.replace(' L2。',' L3。',1),saved.replace('通过','待验证',1)):
            self.plan.write_text(damaged,encoding='utf8')
            with self.assertRaises(ValueError):
                m.verify_matrix()

    def partitions(self):
        script = (m.ROOT / 'tests/cross-device/vessel_partition.py').read_bytes()
        return [[*row[:2],'45000','403','1','1',row[2],*self.hashes[:2],hashlib.sha256(script).hexdigest()]
                for row in self.rows]

    def check_faults(self, rows, record=True):
        source = self.root / 'isolated.tsv'
        with source.open('w',encoding='utf8',newline='') as f:
            writer = csv.writer(f,delimiter='\t',lineterminator='\n')
            writer.writerows([m.PARTITION_HEADER,*rows])
        m.check_partitions(source,Path('client'),Path('vessel'),record=record)
        return source.read_bytes()

    def test_partition_supplement_never_counts_new_matrix_slots_or_replaces_evidence(self):
        self.record(self.rows)
        saved = self.plan.read_bytes()
        target = self.root / m.PARTITION_REPORT
        rows = self.partitions()
        data = self.check_faults(rows,record=False)
        self.assertFalse(target.exists())
        self.check_faults(rows)
        self.check_faults(rows)
        m.verify_matrix()
        self.assertEqual(self.plan.read_bytes(),saved)
        rows[0][2] = '46600'
        with self.assertRaises(ValueError):
            self.check_faults(rows)
        self.assertEqual(target.read_bytes(),data)
        target.write_bytes(data.replace(b'45000', b'44500', 1))
        with self.assertRaises(ValueError):
            m.verify_matrix()

    def test_split_partitions_require_two_whole_networks_and_preserve_rows(self):
        self.record(self.rows)
        rows = self.partitions()
        expected = self.check_faults(rows, record=False)
        lan, tail = self.root/'lan.tsv', self.root/'tail.tsv'
        target = self.root/m.PARTITION_REPORT

        def write(path, subset):
            with path.open('w', encoding='utf8', newline='') as f:
                csv.writer(f, delimiter='\t', lineterminator='\n').writerows([m.PARTITION_HEADER, *subset])

        def verify(*files):
            m.check_partitions(files, Path('client'), Path('vessel'), record=True)

        write(lan, rows[:12])
        write(tail, rows[12:])
        for files in ((), (lan,), (lan, lan), (lan, tail, lan)):
            with self.assertRaises(ValueError):
                verify(*files)
        for invalid in (rows[12:23], rows[11:23], [rows[13], *rows[13:]],
                        [[*rows[12], 'extra'], *rows[13:]],
                        [[*r[:8], '9'*64, r[9]] for r in rows[12:]],
                        [[*r[:9], '9'*64] for r in rows[12:]]):
            write(tail, invalid)
            with self.assertRaises(ValueError):
                verify(lan, tail)
        write(lan, rows[:11] + rows[12:13])
        write(tail, rows[11:12] + rows[13:])
        with self.assertRaises(ValueError):
            verify(lan, tail)
        write(lan, rows[:12])
        write(tail, rows[12:])
        original = tail.read_bytes()
        for damaged in (original[:-1], original.replace(b'\n', b'\r\n'), b'?'+original):
            tail.write_bytes(damaged)
            with self.assertRaises(ValueError):
                verify(lan, tail)
        self.assertFalse(target.exists())
        tail.write_bytes(original)
        verify(tail, lan)
        self.assertEqual(target.read_bytes(), expected)
        self.assertEqual(tail.read_bytes(), original)
        before = self.plan.read_bytes()
        verify(lan, tail)
        verify(target)
        m.verify_matrix()
        self.assertEqual(self.plan.read_bytes(), before)

    def test_partition_rejects_mixed_or_missing_builds_directions_and_lease_expiry(self):
        self.record(self.rows)
        rows = self.partitions()
        for invalid in (rows[:-1], [rows[1],*rows[1:]], [[*rows[0],'unexpected'],*rows[1:]]):
            with self.assertRaises(ValueError):
                self.check_faults(invalid)
        for index, value in ((2,'44999'),(2,'45000\n'),(3,'200'),(4,'0'),(5,'0'),(6,'Public'),
                             (7,'9'*64),(8,'9'*64),(9,'9'*64)):
            changed = rows[0].copy()
            changed[index] = value
            with self.subTest(index=index,value=value), self.assertRaises(ValueError):
                self.check_faults([changed,*rows[1:]])
        with self.assertRaises(ValueError):
            self.check_faults([[*row[:-1],'9'*64] for row in rows])
        self.assertFalse((self.root / m.PARTITION_REPORT).exists())
