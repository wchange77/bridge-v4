import json
from pathlib import Path
import tempfile
import unittest

from PIL import Image

from electron_summary import batch_pages, summarize


class ElectronEvidence(unittest.TestCase):
    def test_incremental_baseline_matches_the_previous_accepted_desktop(self):
        import re
        from check_matrix import PREVIOUS_TASK_REPORT

        project = Path(__file__).resolve().parents[1]
        prior = PREVIOUS_TASK_REPORT.removesuffix('-matrix.tsv')
        record = json.loads((project / 'reports' / (prior + '-compatibility.json')).read_bytes())
        launcher = (project / 'tests/cross-device/electron-pages.sh').read_text(encoding='utf8')
        pinned = re.findall(r'^    previous=([0-9a-f]{40})$', launcher, re.MULTILINE)
        self.assertEqual(pinned, [record['source']['tree']])
        self.assertIn('old="$base/.work/baselines/cindy-' + record['release'].replace('.', '') + '"', launcher)
        self.assertIn('src="$base/.work/cindy-100"', launcher)
        self.assertIn("const base='" + record['release'] + "',files=", launcher)

    def setUp(self):
        home = tempfile.TemporaryDirectory()
        self.addCleanup(home.cleanup)
        self.root = Path(home.name)
        self.plan = {'tree': 'e'*40, 'coverage': {'selected': ['composer', 'topic']}, 'variants': []}
        self.reports = []
        for page in self.plan['coverage']['selected']:
            folder = self.root / page
            report = folder / 'summary.json'
            self.reports.append(report)
            rows = []
            for theme in ('dark', 'light'):
                key = f'{page}.default.{theme}.zh-CN.320x480'
                self.plan['variants'].append(dict(page=page, id=key))
                (folder / key).mkdir(parents=True)
                shot = key + '/opened.png'
                Image.new('RGB', (2, 2), 'white').save(folder / shot)
                rows.append(dict(page=page, id=key, status='passed', role='after', case='default',
                                 viewport={'width': 320, 'height': 480}, theme=theme, locale='zh-CN',
                                 platform='linux', errors=[], warnings=['truncated without title: private data'],
                                 hostMissing=['example'], screenshots=[shot]))
            (folder / 'source-tree.txt').write_text(self.plan['tree'] + '\n')
            Image.new('RGB', (8, 8), 'black').save(folder / 'overview.png')
            report.write_text(json.dumps(dict(status='passed', mode='check', engine='electron', errors=[],
                versions={'electron': '42.0', 'chrome': '148.0'}, cleanup={'runtimeClosed': True, 'scratchRemoved': True},
                variants=rows, pages=[dict(name=page, sourceDigest='c'*64, bundleDigest='d'*64)],
                overviews=['/results/test/overview.png'])))

    def change(self, callback):
        report = self.reports[0]
        data = json.loads(report.read_bytes())
        callback(data)
        report.write_text(json.dumps(data))

    def test_batches_split_pages_deterministically(self):
        tree = self.plan['tree']
        self.assertEqual(batch_pages(self.plan, '1/1', tree), ['composer', 'topic'])
        first = batch_pages(self.plan, '1/2', tree)
        self.plan['variants'].reverse()
        self.assertEqual(first, batch_pages(self.plan, '1/2', tree))
        self.assertEqual(first + batch_pages(self.plan, '2/2', tree), ['composer', 'topic'])
        for value in ['2/1', '1/3', '0/2', '1/0', '1', '../x']:
            with self.assertRaises(ValueError):
                batch_pages(self.plan, value, tree)
        with self.assertRaises(ValueError):
            batch_pages(self.plan, '1/1', 'c'*40)

    def test_reports_must_bind_to_planned_source_tree(self):
        stamp = self.reports[0].with_name('source-tree.txt')
        for text in ['f'*40, '']:
            stamp.write_text(text)
            with self.assertRaisesRegex(ValueError, 'source tree'):
                summarize(self.plan, self.reports)

    def test_exact_coverage_order_independent_and_redacted(self):
        out = summarize(self.plan, self.reports)
        self.assertEqual(out, summarize(self.plan, self.reports[::-1]))
        self.assertEqual((out['passed'], out['screenshots'], out['overviews']), (4, 4, 2))
        self.assertEqual(out['warnings'], {'truncated': 4})
        self.assertEqual(out['distinctMissingHostMembers'], 1)
        for secret in ['private data', 'example', str(self.root)]:
            self.assertNotIn(secret, json.dumps(out))

    def test_no_omissions_or_duplicates(self):
        with self.assertRaises(ValueError):
            summarize(self.plan, self.reports[:1])
        with self.assertRaises(ValueError):
            summarize(self.plan, self.reports + self.reports[:1])
        raw = self.reports[0].read_bytes()
        self.change(lambda data: data['variants'][0]['screenshots'].extend(data['variants'][0]['screenshots']))
        with self.assertRaisesRegex(ValueError, 'duplicate screenshot'):
            summarize(self.plan, self.reports)
        self.reports[0].write_bytes(raw)
        self.change(lambda data: data['variants'].append(data['variants'][0]))
        with self.assertRaises(ValueError):
            summarize(self.plan, self.reports)

    def test_mixed_or_failed_results_are_rejected(self):
        raw = self.reports[0].read_bytes()
        for replacement in [dict(engine='chromium'), dict(cleanup={}), dict(status='failed'),
                            dict(versions={'electron': '41', 'chrome': '147'})]:
            self.change(lambda data: data.update(replacement))
            with self.assertRaises(ValueError):
                summarize(self.plan, self.reports)
            self.reports[0].write_bytes(raw)
        for replacement in [dict(theme='light'), dict(status='failed'), dict(errors=['unavailable']),
                            dict(screenshots=['../opened.png']), dict(screenshots=[])]:
            self.change(lambda data: data['variants'][0].update(replacement))
            with self.assertRaises(ValueError):
                summarize(self.plan, self.reports)
            self.reports[0].write_bytes(raw)

    def test_no_extra_or_corrupt_images(self):
        extra = self.reports[0].parent / 'other.png'
        extra.write_bytes(b'not a PNG')
        with self.assertRaises(ValueError):
            summarize(self.plan, self.reports)
        extra.replace(self.reports[0].parent / 'overview.png')
        with self.assertRaises(OSError):
            summarize(self.plan, self.reports)

    def test_parallel_png_verification_matches_serial_and_rejects_unchecked_runs(self):
        expected = summarize(self.plan, self.reports, workers=1)
        self.assertEqual(expected, summarize(self.plan, self.reports[::-1], workers=4))
        for workers in [0, -1, 9, True, 1.5]:
            with self.assertRaises(ValueError):
                summarize(self.plan, self.reports, workers=workers)
        next(self.reports[0].parent.glob('*/opened.png')).write_bytes(b'incomplete')
        with self.assertRaises(OSError):
            summarize(self.plan, self.reports, workers=4)

    def test_rejects_image_replacement_during_verification(self):
        from unittest.mock import patch
        shot = next(self.reports[0].parent.glob('*/opened.png'))
        original = Image.open

        def replace(stream):
            if Path(stream.name) == shot:
                replacement = self.root / 'other.png'
                Image.new('RGB', (2, 2), 'blue').save(replacement)
                replacement.replace(shot)
            return original(stream)

        with patch.object(Image, 'open', side_effect=replace), self.assertRaises((ValueError, OSError)):
            summarize(self.plan, self.reports)

    def test_no_symlinked_screenshots(self):
        shot = next(self.reports[0].parent.glob('*/opened.png'))
        shot.rename(self.root / 'outside.png')
        shot.symlink_to(self.root / 'outside.png')
        with self.assertRaises(ValueError):
            summarize(self.plan, self.reports)
