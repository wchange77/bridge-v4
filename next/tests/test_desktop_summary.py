"""The complete test run must agree with Vitest's file list and assertion results."""
import hashlib
import unittest

from desktop_summary import desktop_path, summarize


def shard(path, *states):
    return dict(
        success=True, numFailedTestSuites=0, numFailedTests=0,
        numTotalTests=len(states), numPassedTests=states.count('passed'),
        numPendingTests=states.count('pending') + states.count('skipped'),
        numTodoTests=states.count('todo'),
        testResults=[dict(name=path, status='passed', assertionResults=[
            dict(status=status) for status in states
        ])],
    )


def named_shard(path, *cases):
    report = shard(path, *(state for _, state in cases))
    for test, (name, _) in zip(report['testResults'][0]['assertionResults'], cases):
        test['fullName'] = name
    return report


class DesktopSummaryTest(unittest.TestCase):
    first = '/checkout/apps/desktop/src/a.test.ts'
    second = '/checkout/apps/desktop/src/b.test.ts'

    def test_digest_and_counts_are_stable_across_worktrees_and_order(self):
        manifest = [dict(file=self.second), dict(file=self.first)]
        one = shard(r'C:\work\apps\desktop\src\a.test.ts', 'passed', 'pending')
        two = shard('/tmp/apps/desktop/src/b.test.ts', 'skipped', 'todo', 'passed')
        expected = hashlib.sha256(b'src/a.test.ts\nsrc/b.test.ts').hexdigest()
        for results in [[two, one], [one, two]]:
            self.assertEqual(summarize(manifest, results), dict(
                files=2, passed=2, skipped=2, todo=1, failed=0, fileSetSha256=expected))

    def test_requires_the_exact_set_once(self):
        first, second = dict(file=self.first), dict(file=self.second)
        a, b = shard(self.first, 'passed'), shard(self.second, 'passed')
        for manifest, results in [([], []), ([first, first], [a]), ([first, second], [b]),
                                  ([first], [b]), ([first], [a, a])]:
            with self.assertRaises(ValueError):
                summarize(manifest, results)

    def test_refuses_failed_empty_or_inconsistent_results(self):
        sample = shard(self.first, 'passed')
        bad = shard(self.first, 'passed')
        bad['testResults'][0]['status'] = 'failed'
        for report in [bad, shard(self.first), shard(self.first, 'failed'),
                       dict(sample, numTotalTests=2), dict(sample, numPassedTests=0),
                       dict(sample, numPendingTests=1), dict(sample, numTodoTests=1),
                       dict(sample, numFailedTestSuites=1), dict(sample, numFailedTests=1),
                       dict(sample, success=False), dict(sample, testResults=[])]:
            with self.assertRaises(ValueError):
                summarize([dict(file=self.first)], [report])

    def test_invalid_or_ambiguous_file_names(self):
        for name in ['src/a.ts', '/apps/desktop/../a.ts', '/apps/desktop//a.ts',
                     r'C:\apps\desktop\src\.\a.ts', '/apps/desktop/']:
            with self.assertRaises(ValueError):
                desktop_path(name)

    def test_supplements_only_cover_unique_skips_in_the_same_file(self):
        manifest = [dict(file=self.first), dict(file=self.second)]
        baseline = [named_shard(self.first, ('A', 'passed'), ('B', 'skipped'), ('C', 'pending')),
                    named_shard(self.second, ('B', 'skipped'))]
        one = named_shard(self.first, ('A', 'passed'), ('B', 'passed'), ('C', 'skipped'))
        two = named_shard(self.first, ('B', 'skipped'), ('C', 'passed'))
        expected = summarize(manifest, baseline)
        actual = summarize(manifest, baseline, [one, one, two])
        self.assertEqual(actual.pop('supplements'), dict(alreadyPassed=1, newlyCovered=2, stillSkipped=1))
        self.assertEqual(actual, expected)

    def test_optional_remaining_counts_have_no_titles_logs_or_checkout_paths(self):
        manifest = [dict(file=self.first), dict(file=self.second)]
        base = named_shard(r'C:\work\apps\desktop\src\a.test.ts', ('private title', 'pending'),
                           ('also pending', 'skipped'), ('planned', 'todo'))
        base['testResults'][0]['message'] = 'private log'
        other = named_shard(self.second, ('same name', 'skipped'), ('private title', 'skipped'))
        extra = named_shard(self.first, ('private title', 'passed'))
        result = summarize(manifest, [other, base], [extra, extra], list_skipped=True)
        self.assertEqual(list(result['skippedByFile'].items()), [('src/a.test.ts', 1), ('src/b.test.ts', 2)])
        self.assertEqual(sum(result['skippedByFile'].values()), result['supplements']['stillSkipped'])
        for text in ('private', 'work', 'checkout', 'planned', 'same name', 'also pending'):
            self.assertNotIn(text, str(result))

    def test_optional_remaining_counts_without_supplements_and_when_complete(self):
        manifest = [dict(file=self.first)]
        defaults = [named_shard(self.first, ('A', 'skipped'), ('B', 'passed'))]
        self.assertEqual(summarize(manifest, defaults, list_skipped=True)['skippedByFile'], {'src/a.test.ts': 1})
        extra = [named_shard(self.first, ('A', 'passed'))]
        self.assertEqual(summarize(manifest, defaults, extra, list_skipped=True)['skippedByFile'], {})

    def test_refuses_mismatched_or_ambiguous_supplements(self):
        baseline = named_shard(self.first, ('A', 'skipped'), ('B', 'todo'))
        for extra in [named_shard(self.second, ('A', 'passed')), named_shard(self.first, ('C', 'passed')),
                      named_shard(self.first, ('B', 'passed')), named_shard(self.first, ('A', 'skipped')),
                      named_shard(self.first, ('A', 'passed'), ('A', 'passed')), shard(self.first, 'passed'),
                      named_shard(self.first, ('A', 'failed'))]:
            with self.assertRaises(ValueError):
                summarize([dict(file=self.first)], [baseline], [extra])
        duplicate = named_shard(self.first, ('A', 'skipped'), ('A', 'passed'))
        with self.assertRaises(ValueError):
            summarize([dict(file=self.first)], [duplicate], [named_shard(self.first, ('A', 'passed'))])


if __name__ == '__main__':
    unittest.main()
