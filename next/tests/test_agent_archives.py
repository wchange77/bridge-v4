"""Check the independently runnable .crush archives without a user installation."""
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch
from zipfile import ZipFile

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT))
import pack
from plugins.agents import build as agents


class AgentArchives(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        root = Path(tmp.name).resolve()
        self.out = root / 'out'
        for name, value in [('OUT', self.out), ('PLUGINS', root / 'plugins')]:
            target = patch.object(pack, name, value)
            target.start()
            self.addCleanup(target.stop)
        # Source archives deliberately omit the generated plugin folders.
        # Build them from the checked-in modules, without changing the checkout.
        for folder in (*agents.ENGINES, 'bridge-claude'):
            agents.build(folder, agents.ENGINES.get(folder), destination=pack.PLUGINS / 'agents')

    def test_every_native_gateway_contains_the_actual_session_core(self):
        code = (ROOT / 'packages/session-core/ledger.cjs').read_bytes()
        key = 'node/packages/session-core/ledger.cjs'
        for engine in ('codex', 'agy', 'deepseek', 'gemini', 'claude'):
            with self.subTest(engine=engine):
                folder = 'agents/bridge-' + engine
                pack.pack(folder, pack.PACKAGES[folder])
                archive, = self.out.glob(f'crush-{engine}-*.crush')
                with ZipFile(archive) as z:
                    if engine == 'claude':
                        self.assertNotIn(key, z.namelist())
                    else:
                        self.assertIn(key, z.namelist())
                        self.assertEqual(z.read(key), code.replace(b'\r\n', b'\n'))

    def test_missing_relative_dependency_is_rejected_before_output(self):
        folder = 'agents/bridge-codex'
        incomplete = [name for name in pack.PACKAGES[folder] if not name.endswith('/ledger.cjs')]
        with self.assertRaisesRegex(ValueError, 'ledger.cjs'):
            pack.pack(folder, incomplete)
        self.assertFalse(list(self.out.glob('*.crush')))
