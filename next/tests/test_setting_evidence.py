"""A conditional UI result supplements the default search without rewriting it."""
from contextlib import redirect_stdout
import io
import json
from pathlib import Path
import shutil
import tempfile
import unittest
from unittest.mock import patch

import check_matrix as matrix


class SettingEvidenceTest(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        root = Path(tmp.name)
        self.report = root / 'feature-check.tsv'
        self.original = matrix.rows('feature-check.tsv')
        self.version = matrix.release()
        filename = matrix.SUPPLEMENTAL_NOTES[self.version]
        notes = matrix.rows(filename)
        for name in ('feature-check.tsv', filename):
            shutil.copyfile(matrix.REPORTS / name, root / name)
        settings = root / 'renderer/components/settings'
        settings.mkdir(parents=True)
        for note in notes:
            filename, line = note['界面源码'].split(':')
            stub = settings / filename
            if not stub.exists() or len(stub.read_text().splitlines()) < int(line):
                stub.write_text('fixture\n' * int(line))
        for key, value in [('REPORTS', root), ('SRC', root)]:
            change = patch.object(matrix, key, value)
            change.start()
            self.addCleanup(change.stop)
        # The checkout is checked separately. This fixture only has the source
        # lines referenced in the conditional notes, not all 303 declarations.
        declarations = patch.object(matrix, 'verify_declarations')
        self.verify_declarations = declarations.start()
        self.addCleanup(declarations.stop)
        self.column = self.version + ' Ubuntu 入口'
        items = [dict(id=r['稳定标识'], state=r[self.column]) for r in self.original]
        self.lookup = dict(version=self.version, artifact='a' * 64, rows=items,
                           counts=matrix.Counter(i['state'] for i in items))
        self.extra = dict(version=self.version, artifact='a' * 64, rows=sorted(matrix.CONTEXT_UI),
                          width=[75, 80], entries=2, automatic=True, restart=True)
        self.plugins = dict(version=self.version, artifact='a' * 64, rows=sorted(matrix.PLUGIN_UI),
                            im=['approved', 'opened', 'disabled', 'enabled', 'uninstalled'],
                            mcp=['endpoint', 'cindy', 'claude', 'both', 'reset', 'removed'], preserved=True)
        self.initial = self.report.read_bytes()

    def record(self, supplemental=2):
        default = self.report.parent / 'default.json'
        extra = self.report.parent / 'extra.json'
        plugins = self.report.parent / 'plugins.json'
        plugins.write_text(json.dumps(self.plugins))
        default.write_text(json.dumps(self.lookup))
        extra.write_text(json.dumps(self.extra))
        with redirect_stdout(io.StringIO()), patch.object(matrix, 'release', return_value=self.version):
            matrix.record_lookup(default, extra if supplemental else None, plugins if supplemental == 2 else None)

    def test_record_preserves_lookup_and_earlier_evidence(self):
        self.record()
        updated = matrix.rows('feature-check.tsv')
        self.assertEqual(len(updated), 303)
        for original, row in zip(self.original, updated):
            for key in original.keys() - {'当前证据', '本次验证范围'}:
                self.assertEqual(original[key], row[key])
            visible = row[self.column] == '控件可见' or row['稳定标识'] in matrix.CONTEXT_UI | matrix.PLUGIN_UI
            self.assertEqual(row['当前证据'], 'L3' if visible else 'L1')
        first = self.report.read_bytes()
        self.record()
        self.assertEqual(self.report.read_bytes(), first)

    def test_invalid_source_mapping_does_not_replace_a_report(self):
        self.verify_declarations.side_effect = ValueError('Unrecognized source')
        with self.assertRaisesRegex(ValueError, 'Unrecognized source'):
            self.record()
        self.assertEqual(self.report.read_bytes(), self.initial)

    def test_incomplete_or_stale_results_never_replace_a_report(self):
        for key, bad in [('rows', self.extra['rows'][:-1]), ('rows', ['appearance.chatWidth'] * 8),
                         ('version', '0.6.0'), ('automatic', False), ('restart', False),
                         ('width', [75, 75]), ('width', [True, 100]), ('entries', 1)]:
            with self.subTest(key=key), patch.dict(self.extra, {key: bad}):
                with self.assertRaises(ValueError):
                    self.record()
                self.assertEqual(self.report.read_bytes(), self.initial)

    def test_check_uses_new_search_results_before_writing(self):
        # The same number of each result type can mask a baseline shift.
        old = next(x for x in self.lookup['rows'] if x['id'] == 'appearance.chatWidth')
        new = next(x for x in self.lookup['rows'] if x['state'] == '控件可见')
        old['state'], new['state'] = new['state'], old['state']
        with self.assertRaises(ValueError):
            self.record()
        self.assertEqual(self.report.read_bytes(), self.initial)

    def test_same_version_different_binaries_cannot_be_combined(self):
        for report in [self.lookup, self.extra, self.plugins]:
            for digest in [None, '', 'not-a-digest', 'b' * 64]:
                with self.subTest(digest=digest), patch.dict(report, artifact=digest):
                    with self.assertRaises(ValueError):
                        self.record()
                    self.assertEqual(self.report.read_bytes(), self.initial)

    def test_missing_runs_cannot_discard_recorded_observations(self):
        self.record()
        baseline = self.report.read_bytes()
        for count in [0, 1]:
            with self.subTest(reports=count):
                with self.assertRaises(ValueError):
                    self.record(count)
                self.assertEqual(self.report.read_bytes(), baseline)

    def test_plugin_controls_need_lifecycle_choices_and_unchanged_native_data(self):
        for key, bad in [('rows', ['imBot.plugins'] * 2), ('preserved', False), ('version', '0.6.0'),
                         ('im', self.plugins['im'][:-1]), ('mcp', ['endpoint', 'both', 'removed'])]:
            with self.subTest(key=key), patch.dict(self.plugins, {key: bad}):
                with self.assertRaises(ValueError):
                    self.record()
                self.assertEqual(self.report.read_bytes(), self.initial)

    def test_source_notes_cannot_justify_a_ui_claim(self):
        self.record()
        table = matrix.rows('feature-check.tsv')
        source = next(x for x in table if x['稳定标识'] == 'providers.sharing')
        source['当前证据'] = 'L3'
        with self.assertRaises(ValueError):
            matrix.verify_evidence(table)
        source['本次验证范围'] = matrix.EXTRA_UI + 'unverified'
        with self.assertRaises(ValueError):
            matrix.verify_evidence(table)
