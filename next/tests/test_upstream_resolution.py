"""Object comparisons for the local three-way trial report."""
import unittest
from upstream_trial import resolution_rows


class ResolutionTest(unittest.TestCase):
    def test_mode_change_is_a_real_change(self):
        contents = {
            'old': [('a', 'A', '100644'), ('b', 'B', '100644'), ('c', 'C', '100644'), ('d', 'D', '100644')],
            'upstream': [('a', 'E', '100644'), ('b', 'F', '100644'), ('c', 'G', '100644'), ('d', 'H', '100644')],
            'resolved': [('a', 'A', '100644'), ('b', 'F', '100644'), ('c', 'C', '100755')],
        }

        def git(repo, *args):
            self.assertEqual(args[:3], ('ls-tree', '-r', '-z'))
            self.assertEqual(args[4:], ('--', 'a', 'b', 'c', 'd'))
            self.assertEqual(repo, 'original' if args[3] == 'old' else 'updated')
            return b''.join(f'{mode} blob {sha}\t{name}\0'.encode()
                            for name, sha, mode in contents[args[3]])

        result = list(resolution_rows(git, 'original', 'old', 'updated', 'upstream', 'resolved', set('dcab')))
        self.assertEqual([row[1] for row in result], ['与原派生版一致', '与新上游一致', '派生版调整', '已移除'])
        self.assertEqual(result[2][2:], ('100644/C', '100644/G', '100755/C'))
        self.assertEqual(result[3][-1], '-')

    def test_empty_conflicts_do_not_scan_the_tree(self):
        result = resolution_rows(self.fail, '', '', '', '', '', set())
        self.assertEqual(list(result), [])

    def test_unexpected_objects_are_refused(self):
        for response in (b'040000 tree A\ta\0', b'100644 blob A\tunknown\0'):
            with self.assertRaisesRegex(ValueError, 'Unexpected'):
                list(resolution_rows(lambda *args: response, '', '', '', '', '', {'a'}))


if __name__ == '__main__':
    unittest.main()
