"""Check complete Vitest shard coverage and emit counts without test output."""
import argparse
from collections import Counter, defaultdict
import hashlib
import json
from pathlib import Path


def desktop_path(name):
    name = name.replace('\\', '/')
    _, separator, relative = name.rpartition('/apps/desktop/')
    if not separator or any(part in ('', '.', '..') for part in relative.split('/')):
        raise ValueError('Expected a desktop test file')
    return relative


def check_report(report, label):
    if (report.get('success') is not True or report['numFailedTestSuites'] or
            report['numFailedTests'] or not report['testResults']):
        raise ValueError(f'Failed or incomplete {label}')
    counts = Counter()
    files = {}
    for suite in report['testResults']:
        name = desktop_path(suite['name'])
        if name in files or suite['status'] not in ('passed', 'skipped', 'pending'):
            raise ValueError(f'Unsuccessful or duplicate file in {label}')
        tests = suite['assertionResults']
        if suite['status'] == 'passed' and not tests:
            raise ValueError(f'No assertions in a passed file in {label}')
        if suite['status'] != 'passed' and any(t['status'] == 'passed' for t in tests):
            raise ValueError(f'Passed assertion in a skipped file in {label}')
        files[name] = tests
        counts.update(test['status'] for test in tests)
    if (set(counts) - {'passed', 'skipped', 'todo', 'pending'} or
            counts['passed'] != report['numPassedTests'] or
            counts['skipped'] + counts['pending'] != report['numPendingTests'] or
            counts['todo'] != report['numTodoTests'] or sum(counts.values()) != report['numTotalTests']):
        raise ValueError(f'Inconsistent assertion counts in {label}')
    return files, counts


def supplemental_passes(reports):
    # A filtered Vitest run includes all unselected cases as skipped. Only
    # positive evidence can add coverage. Repeated runs contribute once.
    passed = defaultdict(set)
    for number, report in enumerate(reports, 1):
        files, counts = check_report(report, f'supplement {number}')
        if not counts['passed']:
            raise ValueError(f'No passing assertions in supplement {number}')
        for name, tests in files.items():
            titles = [t.get('fullName') for t in tests if t['status'] == 'passed']
            if any(not isinstance(t, str) or not t for t in titles) or len(titles) != len(set(titles)):
                raise ValueError(f'Missing or ambiguous assertion name in supplement {number}')
            if titles:
                passed[name].update(titles)
    return passed


def summarize(manifest, results, supplements=(), *, list_skipped=False):
    expected = {desktop_path(item['file']) for item in manifest}
    if not expected or len(expected) != len(manifest):
        raise ValueError('Empty or duplicate desktop file list')
    extra = supplemental_passes(supplements)
    if not extra.keys() <= expected:
        raise ValueError('Unknown desktop file in supplements')
    seen = set()
    stats = Counter()
    overlap = Counter()
    remaining = {}
    for number, report in enumerate(results, 1):
        files, counts = check_report(report, f'shard {number}')
        if not files.keys() <= expected or seen.intersection(files):
            raise ValueError(f'Unexpected or duplicate file in shard {number}')
        seen.update(files)
        stats.update(counts)
        for name in files.keys() & extra.keys():
            titles = Counter(t.get('fullName') for t in files[name])
            if any(titles[title] != 1 for title in extra[name]):
                raise ValueError(f'Unknown or ambiguous supplemental assertion in shard {number}')
            overlap.update(t['status'] for t in files[name] if t.get('fullName') in extra[name])
        if list_skipped:
            for name, tests in files.items():
                covered_titles = extra.get(name, ())
                count = sum(t['status'] in ('skipped', 'pending') and t.get('fullName') not in covered_titles
                            for t in tests)
                if count:
                    remaining[name] = count
    if seen != expected:
        raise ValueError(f'Missing {len(expected - seen)} desktop files')
    result = dict(files=len(seen), passed=stats['passed'], skipped=stats['skipped'] + stats['pending'],
                  todo=stats['todo'], failed=0,
                  fileSetSha256=hashlib.sha256('\n'.join(sorted(seen)).encode()).hexdigest())
    if extra:
        if overlap['todo']:
            raise ValueError('A todo assertion changed between the default and supplemental runs')
        covered = overlap['skipped'] + overlap['pending']
        result['supplements'] = dict(alreadyPassed=overlap['passed'], newlyCovered=covered,
                                     stillSkipped=result['skipped'] - covered)
    if list_skipped:
        result['skippedByFile'] = dict(sorted(remaining.items()))
    return result


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('manifest', type=Path, help='vitest list --filesOnly --json=...')
    parser.add_argument('shards', type=Path, nargs='+', help='vitest run JSON reports')
    parser.add_argument('--supplement', type=Path, action='append', default=[],
                        help='optional test run on the same sources, repeat per report')
    parser.add_argument('--list-skipped', action='store_true',
                        help='show remaining skipped counts by desktop-relative file, without test titles or logs')
    args = parser.parse_args()
    print(json.dumps(summarize(json.loads(args.manifest.read_bytes()),
                               (json.loads(p.read_bytes()) for p in args.shards),
                               (json.loads(p.read_bytes()) for p in args.supplement),
                               list_skipped=args.list_skipped)))
