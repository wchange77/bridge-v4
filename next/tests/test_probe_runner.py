"""Verify that only an intact, unambiguous public fixture can report success."""
import contextlib
import hashlib
import importlib.util
import io
import os
from pathlib import Path
import subprocess
import sys
import unittest
from unittest.mock import patch

SOURCE = Path(__file__).parent / 'cross-device' / 'run-isolated.py'
SPEC = importlib.util.spec_from_file_location('isolated_probe', SOURCE)
probe = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(probe)


class IsolatedProbeTest(unittest.TestCase):
    data = b'// synthetic fixture\n'
    digest = hashlib.sha256(data).hexdigest()

    def test_mutated_or_oversized_probe_is_never_executed(self):
        with patch.object(probe.subprocess, 'run') as runner:
            for content in (self.data + b' ', bytes(2_000_001)):
                digest = self.digest if len(content) < 100 else hashlib.sha256(content).hexdigest()
                with self.assertRaises(ValueError):
                    probe.check(content, digest, sys.executable)
            runner.assert_not_called()

    def test_disposable_paths_and_minimum_environment(self):
        work = []

        def check_invocation(command, *, cwd, env, timeout, capture_output):
            work.append(cwd)
            self.assertEqual(command, [str(Path(sys.executable).resolve()), str(cwd / 'probe.cjs')])
            self.assertEqual((cwd / 'probe.cjs').read_bytes(), self.data)
            self.assertNotIn('CRUSH_TEST_SENTINEL', env)
            for name in ('HOME', 'USERPROFILE', 'TEMP', 'TMP', 'TMPDIR', 'APPDATA', 'LOCALAPPDATA'):
                self.assertEqual(Path(env[name]), cwd)
            self.assertTrue(capture_output)
            self.assertGreater(timeout, 0)
            return subprocess.CompletedProcess(command, 0, b'APPROVAL_LOCK_OK probe\n', b'')

        with patch.dict(os.environ, CRUSH_TEST_SENTINEL='fixture'), \
                patch.object(probe.subprocess, 'run', side_effect=check_invocation), \
                contextlib.redirect_stdout(io.StringIO()):
            self.assertEqual(probe.check(self.data, self.digest, sys.executable), 0)
        self.assertEqual(len(work), 1)
        self.assertFalse(work[0].exists())

    def test_exactly_one_success_marker_and_zero_exit_are_required(self):
        cases = [
            (0, b'NATIVE_CORE_OK test', 0),
            (0, b'RUNTIME_UPGRADE_OK test', 0),
            (0, b'RUNTIME_UPGRADE_FAIL test', 1),
            (0, b'NATIVE_CORE_OK test\nRUNTIME_UPGRADE_OK test', 1),
            (0, b'RUNTIME_UPGRADE_OK one\nRUNTIME_UPGRADE_FAIL two', 1),
            (0, b'HISTORY_PROBE_OK test', 0),
            (0, b'APPROVAL_LOCK_OK test', 0),
            (0, b'APPROVAL_LOCK_OK test\nAPPROVAL_LOCK_FAILED test', 1),
            (0, b'HISTORY_PROBE_OK test\nNATIVE_CORE_OK test', 1),
            (0, b'not a result', 1),
            (1, b'APPROVAL_LOCK_OK test', 1),
        ]
        for status, output, expected in cases:
            result = subprocess.CompletedProcess([], status, output, b'')
            with self.subTest(status=status, output=output), \
                    patch.object(probe.subprocess, 'run', return_value=result), \
                    contextlib.redirect_stdout(io.StringIO()):
                self.assertEqual(probe.check(self.data, self.digest, sys.executable), expected)
