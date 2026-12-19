"""Exercise shell transport with generated files, without any live installation."""
from pathlib import Path
import os
import tempfile
import unittest
import zipfile

from cindy.archive_shell import WIN_RELATIVE_LIMIT, check_windows_name, inventory, verify, write


class ArchiveTest(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.work = Path(folder.name).resolve()
        self.base = self.work / 'app'
        self.nested = self.base / '舰桥 目录'
        self.nested.mkdir(parents=True)
        self.binary = self.nested / 'test'
        self.binary.write_bytes(b'example')
        os.utime(self.binary, (1, 1))
        (self.base / 'empty').mkdir()

    def test_portable_file_round_trip(self):
        for platform in ['win', 'mac']:
            with self.subTest(platform=platform):
                files = inventory(self.base, platform)
                out = self.work / platform
                write(out, files, platform)
                verify(out, files, platform)
                self.binary.write_bytes(b'damaged')
                with self.assertRaisesRegex(ValueError, 'Changed file'):
                    verify(out, files, platform)
                self.binary.write_bytes(b'example')

    def test_added_entry_is_rejected(self):
        files = inventory(self.base, 'win')
        out = self.work / 'bad.zip'
        write(out, files, 'win')
        with zipfile.ZipFile(out, 'a') as archive:
            archive.writestr('../sample', b'junk')
        with self.assertRaisesRegex(ValueError, 'Unknown'):
            verify(out, files, 'win')

    def test_windows_zip_reader_budget_counts_surrogate_pairs(self):
        prefix = 'resources/' + 'a' * (WIN_RELATIVE_LIMIT - len('resources/') - 2)
        check_windows_name(prefix + '🚢')
        with self.assertRaisesRegex(ValueError, 'too long'):
            check_windows_name(prefix + '🚢x')
        for part in ['CON.txt', 'lpt¹.doc', 'x:meta', 'test.', 'test ', 'a?b', 'aux', 'Nul .out']:
            with self.subTest(part=part), self.assertRaisesRegex(ValueError, 'Invalid Windows'):
                check_windows_name('resources/' + part)

    def test_ambiguous_unicode_names_and_hidden_metadata_are_refused(self):
        (self.base / 'é').touch()
        (self.base / 'e\u0301').touch()
        if len([p for p in self.base.iterdir() if p.name.startswith(('é', 'e\u0301'))]) == 2:
            with self.assertRaisesRegex(ValueError, 'Non-portable'):
                inventory(self.base, 'mac')
        (self.base / '.ENV').touch()
        with self.assertRaisesRegex(ValueError, 'Non-portable'):
            inventory(self.base, 'win')

    @unittest.skipIf(os.name == 'nt', 'Unix framework links')
    def test_framework_links(self):
        alias = self.base / 'link'
        alias.symlink_to(self.binary.relative_to(self.base))
        files = inventory(self.base, 'mac')
        out = self.work / 'shell.tar.gz'
        write(out, files, 'mac')
        verify(out, files, 'mac')
        with self.assertRaisesRegex(ValueError, 'Unexpected archive link'):
            inventory(self.base, 'win')
        alias.unlink()
        alias.symlink_to('../shell.tar.gz')
        with self.assertRaisesRegex(ValueError, 'Unexpected archive link'):
            inventory(self.base, 'mac')
        with self.assertRaisesRegex(ValueError, 'Changed link'):
            verify(out, files, 'mac')


if __name__ == '__main__':
    unittest.main()
