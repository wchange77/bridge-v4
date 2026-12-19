"""The native ZIP probe contains only the selected public dependency trees."""
import importlib.util
from pathlib import Path
import tempfile
import unittest
from zipfile import ZipFile

source = Path(__file__).with_name('cross-device') / 'windows-archive.py'
spec = importlib.util.spec_from_file_location('windows_archive_fixture', source)
windows = importlib.util.module_from_spec(spec)
spec.loader.exec_module(windows)


class WindowsFixtureTest(unittest.TestCase):
    def test_minimal_contents_reproducibility_and_all_names(self):
        with tempfile.TemporaryDirectory() as name:
            root = Path(name)
            src = root / 'original.zip'
            fixture = root / 'qa.zip'
            again = root / 'again.zip'
            included = [lib + 'index.js' for lib in windows.LIBRARIES]
            hidden = ['crush-bridge.exe', 'resources/app.asar', 'resources/设置/示例.json',
                      windows.LIBRARIES[0].rstrip('/') + '-other/test.js']
            with ZipFile(src, 'x') as archive:
                archive.writestr('resources/', b'')
                for key in included + hidden:
                    archive.writestr(key, ('fixture bytes ' + key).encode())
            windows.fixture(src, fixture)
            windows.fixture(src, again)
            self.assertEqual(fixture.read_bytes(), again.read_bytes())
            with ZipFile(src) as original, ZipFile(fixture) as probe:
                self.assertEqual(original.namelist() + [windows.WORKER], probe.namelist())
                self.assertTrue(probe.getinfo('resources/').is_dir())
                for key in included:
                    self.assertEqual(probe.read(key), original.read(key))
                for key in hidden:
                    self.assertEqual(probe.read(key), b'')
                self.assertEqual(probe.read(windows.WORKER), source.with_name(windows.WORKER).read_bytes())

    def test_unverified_data_is_rejected_before_any_extraction(self):
        with self.assertRaisesRegex(ValueError, 'verified'):
            windows.check(b'fixture', 'wrong-digest', 'unused')
