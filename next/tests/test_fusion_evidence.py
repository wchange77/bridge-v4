"""Keep the cross-project ledger navigable in a checkout and in an extracted source release."""
from pathlib import Path
import re
import unittest

import check_matrix as matrix


ROOT = Path(__file__).resolve().parents[1]
LEDGER = ROOT / 'reports' / 'fusion-acceptance.md'
LINK = re.compile(r'\[[^\]]+\]\(([^)]+)\)')
PROJECTS = {'Crush + Cindy', 'T3 Code', 'Kettu', 'Orca', 'Antumi', 'Paseo', 'GUGU', 'Pontia'}
EXTERNAL = {'真实 IM', '物理手机', '实际云端', '真实模型'}


class FusionEvidence(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.text = LEDGER.read_text(encoding='utf-8')
        cls.rows = []
        for line in cls.text.splitlines():
            if line.startswith('| ') and not line.startswith(('| 来源 |', '| 验收项 |')):
                cls.rows.append([field.strip() for field in line.strip('|').split('|')])

    def test_projects_and_external_checks_are_separate(self):
        self.assertIn('../reports/fusion-acceptance.md',
                      LINK.findall((ROOT / 'docs/HANDOFF.md').read_text(encoding='utf-8')))
        self.assertEqual({r[0] for r in self.rows if len(r) == 8}, PROJECTS)
        self.assertTrue(EXTERNAL <= {r[0] for r in self.rows if len(r) == 7})
        keys = [tuple(r[:-6]) for r in self.rows]
        self.assertEqual(len(set(keys)), len(keys), 'duplicate acceptance item')

    def test_added_sources_are_tracked_per_capability(self):
        required = {
            'GUGU': {'持久身份', '离线交接', '技能去重', '资源监控'},
            'Pontia': {'手机 PWA', '原生额度', '话题', '依赖调度', '项目记忆'},
        }
        for project, items in required.items():
            with self.subTest(project=project):
                actual = {row[1] for row in self.rows if len(row) == 8 and row[0] == project}
                self.assertFalse(items - actual, sorted(items - actual))

    def test_each_item_has_a_target_entry_result_evidence_and_next_step(self):
        for row in self.rows:
            with self.subTest(item=row[:-6]):
                self.assertIn(len(row), (7, 8))
                self.assertTrue(all(row))
                target, code, entry, result, evidence, followup = row[-6:]
                self.assertRegex(target, r'\d+\.\d+\.\d+')
                self.assertIn('`', code)
                self.assertRegex(result, '源码|模拟|实机|正式|待验')
                self.assertTrue(LINK.findall(evidence))
                for field in (entry, followup):
                    self.assertNotIn(field, ('—', '-', 'TODO'))

    def test_current_build_reports_are_linked_from_the_ledger(self):
        # Older reports stay available, but must not substitute for the active run.
        current = {matrix.TASK_REPORT, matrix.PARTITION_REPORT, matrix.MESSAGE_REPORT, matrix.CONTROL_REPORT,
                   matrix.WORKFLOW_REPORT}
        self.assertTrue(current <= set(LINK.findall(self.text)))
        self.assertIn(matrix.release(), self.text)

    def test_local_evidence_and_heading_links(self):
        handoff = ROOT / 'docs/HANDOFF.md'
        notes = handoff.read_text(encoding='utf-8')
        self.assertLessEqual(len(notes.splitlines()), 40)
        self.assertEqual(len(re.findall(r'^## ', notes, re.M)), 4)
        plan = ROOT / 'docs/architecture/CRUSH-INTEGRATION.md'
        self.assertIn('architecture/CRUSH-INTEGRATION.md', LINK.findall(notes))
        for page in (LEDGER, handoff, plan, ROOT / 'reports/2026-12-16-crush-080.md',
                     ROOT / 'reports/2026-12-17-crush-085.md'):
            for link in LINK.findall(page.read_text(encoding='utf-8')):
                if link.startswith(('https://', 'http://')):
                    continue
                with self.subTest(page=page.name, link=link):
                    file, _, heading = link.partition('#')
                    path = (page.parent / file).resolve() if file else page
                    self.assertTrue(path.is_relative_to(ROOT))
                    self.assertTrue(path.exists())
                    if heading:
                        titles = re.findall(r'^#{1,6}\s+(.+)$', path.read_text(encoding='utf-8'), re.M)
                        self.assertIn(heading, titles)
