"""Reject partial runs, misplaced real-device claims and wrong fixtures."""
import csv
import io
import itertools
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

import check_matrix as m


class ControlEvidence(unittest.TestCase):
    def setUp(self):
        folder=tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.root=Path(folder.name)
        self.report=self.root/'incoming.tsv'
        self.plan=self.root/'device-matrix.tsv'
        self.artifacts=tuple(letter*64 for letter in '12345678')
        self.media=dict(zip(m.DEVICES,[s*64 for s in 'abcc']))
        self.table=[]
        for pair,network,mode in itertools.product(itertools.permutations(m.DEVICES,2),m.PATHS,m.ACTIONS[1:]):
            screen=mode=='整屏控制'
            medium='合成 JPEG 与模拟键鼠' if screen else ('ConPTY 固定回显' if pair[1] in m.DEVICES[2:] else 'PTY 固定回显')
            self.table.append([*pair,network,mode,'22.22.3','22.22.3','加密中继',medium,'2','6','1',
                               '1' if screen else '0','32768' if screen else '0','2','1','1','1','1','2','2','1500',
                               *self.artifacts,self.media[pair[0]],self.media[pair[1]]])
        for change in (patch.object(m,'REPORTS',self.root),patch.object(m,'release',return_value='1.0.0'),
                       patch.object(m,'control_hashes',return_value=(self.artifacts,self.media))):
            change.start()
            self.addCleanup(change.stop)
        fields=['发起端','执行端','路径','业务','状态','验收条件','结果','证据或不适用原因']
        with self.plan.open('w',encoding='utf8',newline='') as stream:
            out=csv.writer(stream,delimiter='\t',lineterminator='\n')
            out.writerow(fields)
            out.writerows([*row,'待验证',''] for row in m.cases())
        self.before=self.plan.read_bytes()

    def encode(self):
        out=io.StringIO(newline='')
        writer=csv.writer(out,delimiter='\t',lineterminator='\n')
        writer.writerow(m.CONTROL_HEADER)
        writer.writerows(self.table)
        return out.getvalue().encode()

    def record(self,raw=None):
        self.report.write_bytes(self.encode() if raw is None else raw)
        m.check_control(self.report,Path('client'),Path('bridge'),record=True)

    def test_all_observations_have_explicit_media_levels(self):
        self.record()
        original=self.plan.read_bytes()
        self.record()
        self.assertEqual(self.plan.read_bytes(),original)
        m.verify_matrix()
        for row in m.rows(self.plan.name):
            self.assertEqual(row['结果'],{'整屏控制':'模拟通过','远程终端':'通过','任务协作':'待验证'}[row['业务']])
            if row['业务']=='整屏控制':
                self.assertIn('合成 JPEG 与模拟键鼠',row['证据或不适用原因'])
        self.plan.write_bytes(original.replace('模拟通过'.encode(),'通过'.encode(),1))
        with self.assertRaises(ValueError):
            m.verify_matrix()

    def test_each_check_rejects_a_wrong_measurement_or_mixed_build(self):
        for col in range(len(m.CONTROL_HEADER)):
            with self.subTest(column=col):
                saved=self.table[1][col]
                self.table[1][col]='f'*64 if col>=21 else ('100' if col==20 else '0')
                if self.table[1][col]==saved:
                    self.table[1][col]='1'
                with self.assertRaises(ValueError):
                    self.record()
                self.table[1][col]=saved
        self.assertEqual(self.plan.read_bytes(),self.before)
        self.assertFalse((self.root/m.CONTROL_REPORT).exists())

    def test_real_desktop_claims_and_loopback_do_not_qualify(self):
        for col,value in [(0,'fixture-a'),(2,'loopback'),(6,'直连'),(7,'实机桌面'),(4,'21.4.1')]:
            saved=self.table[1][col]
            self.table[1][col]=value
            with self.assertRaises(ValueError):
                self.record()
            self.table[1][col]=saved
        self.assertEqual(self.plan.read_bytes(),self.before)

    def test_missing_row_duplicate_hidden_data_and_replacement_fail(self):
        raw=self.encode()
        for malformed in [raw[:-1],raw+b'\n',raw.replace(b'\n',b'\r\n'),raw+b'debug\n',b'a'*65537]:
            with self.assertRaises(ValueError):
                self.record(malformed)
        last=self.table.pop()
        with self.assertRaises(ValueError):
            self.record()
        self.table.append(self.table[0])
        with self.assertRaises(ValueError):
            self.record()
        self.table[-1]=last
        self.record()
        self.table[0][20]='2800'
        with self.assertRaises(ValueError):
            self.record()
        self.assertEqual((self.root/m.CONTROL_REPORT).read_bytes(),raw)
