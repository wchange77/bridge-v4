"""The shared device harness must reject workstation-specific paths."""
import base64
import importlib.util
from pathlib import Path
import unittest


HERE = Path(__file__).resolve().parent / 'cross-device'
spec = importlib.util.spec_from_file_location('qa_task_matrix', HERE / 'task_matrix.py')
matrix = importlib.util.module_from_spec(spec)
spec.loader.exec_module(matrix)


class PeerPayload(unittest.TestCase):
    def test_machine_paths_fail_closed(self):
        for payload in (b'/home/example/source', b'/Users/Example/Test',
                        rb'D:\Users\Example\file', b'C:/users/guest/test', b'/home/data_example',
                        b'.codex-bridge-clean', b'BEGIN PRIVATE KEY', b'x' * 1_000_001):
            with self.subTest(payload=payload[:50]):
                with self.assertRaisesRegex(RuntimeError, 'unexpected artifact'):
                    matrix.packed(payload)

    def test_real_synthetic_drivers_are_unchanged(self):
        for name in ('matrix-peer.cjs', 'control-peer.cjs', 'message-peer.cjs', 'workflow-matrix-peer.cjs'):
            with self.subTest(name=name):
                data = (HERE / name).read_bytes()
                result = matrix.packed(data)
                self.assertEqual(matrix.sha(data), result['hash'])
                self.assertEqual(data, base64.b64decode(result['data'], validate=True))
