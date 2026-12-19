"""Check a Cindy Electron plan, all shard results and their PNG evidence."""
import argparse
from collections import Counter
from concurrent.futures import ThreadPoolExecutor
import hashlib
import json
import os
from pathlib import Path
import re

from PIL import Image


def require(condition, message):
    if not condition:
        raise ValueError(message)


def digest(data):
    return hashlib.sha256(data).hexdigest()


def manifest_digest(rows):
    return digest(json.dumps(sorted(rows), separators=(',', ':')).encode())


def image_digest(root, relative):
    path = root / relative
    require(path.resolve().is_relative_to(root) and not path.parent.is_symlink() and
            path.is_file() and not path.is_symlink(), 'Missing or unsafe screenshot')
    def identity(info):
        return info.st_dev, info.st_ino, info.st_size, info.st_mtime_ns, info.st_ctime_ns

    before = identity(path.lstat())
    with path.open('rb') as stream:
        require(identity(os.fstat(stream.fileno())) == before, 'Replaced screenshot')
        value = hashlib.file_digest(stream, 'sha256').hexdigest()
        stream.seek(0)
        with Image.open(stream) as picture:
            require(picture.format == 'PNG' and min(picture.size) > 0, 'Invalid PNG')
            picture.load()
        require(identity(os.fstat(stream.fileno())) == before and identity(path.lstat()) == before
                and path.resolve().is_relative_to(root) and not path.parent.is_symlink(),
                'Screenshot changed during verification')
    return value


def expected_cases(plan):
    expected = {row['id']: row['page'] for row in plan['variants']}
    require(expected and len(expected) == len(plan['variants']), 'Empty or duplicate plan')
    selected = plan['coverage']['selected']
    require(set(selected) == set(expected.values()) and len(set(selected)) == len(selected),
            'Plan does not cover all selected pages')
    require(all(re.fullmatch(r'[a-z0-9][a-z0-9-]*', name) for name in selected), 'Invalid page name')
    return expected


def batch_pages(plan, batch, tree):
    require(re.fullmatch('[0-9a-f]{40}', tree) and plan.get('tree') == tree, 'Stale source tree')
    match = re.fullmatch(r'([1-9][0-9]*)/([1-9][0-9]*)', batch)
    require(match, 'Expected a one-based batch such as 1/8')
    index, total = map(int, match.groups())
    counts = Counter(expected_cases(plan).values())
    require(index <= total <= len(counts), 'Batch out of range')
    # Assign whole pages, largest first. Each entry point also incurs a separate build.
    groups = [[] for _ in range(total)]
    costs = [0] * total
    for page in sorted(counts, key=lambda name: (-counts[name], name)):
        group = min(range(total), key=costs.__getitem__)
        groups[group].append(page)
        costs[group] += counts[page] + 4
    return groups[index - 1]


def summarize(plan, summaries, *, workers=None):
    if workers is None:
        workers = min(4, os.cpu_count() or 1)
    require(type(workers) is int and 1 <= workers <= 8, 'Use 1 to 8 image readers')
    with ThreadPoolExecutor(max_workers=workers) as pool:
        return verify_shards(plan, summaries, pool)


def verify_shards(plan, summaries, pool):
    expected = expected_cases(plan)
    tree = plan['tree']
    require(re.fullmatch('[0-9a-f]{40}', tree), 'Invalid source tree')
    seen, pages, pictures, overviews = set(), {}, [], []
    themes, warnings, missing = Counter(), Counter(), set()
    versions = None
    with_warnings = with_missing = 0
    for report in summaries:
        root = report.parent.resolve()
        stamp = root / 'source-tree.txt'
        require(stamp.is_file() and not stamp.is_symlink() and stamp.read_text().strip() == tree,
                'Missing or mismatched source tree')
        data = json.loads(report.read_bytes())
        require(data['status'] == 'passed' and data['mode'] == 'check' and data['engine'] == 'electron'
                and data['errors'] == [] and data['cleanup'] == {'runtimeClosed': True, 'scratchRemoved': True},
                'Failed, incomplete or non-Electron shard')
        require(data['versions'].get('electron') and data['versions'].get('chrome'), 'Missing engine versions')
        versions = versions or data['versions']
        require(versions == data['versions'], 'Mixed runtime versions')
        by_page = Counter(row['page'] for row in data['variants'])
        require(by_page and len(data['pages']) == len(by_page)
                and set(by_page) == {item['name'] for item in data['pages']}, 'Inconsistent page list')
        for item in data['pages']:
            name = item['name']
            require(name not in pages, 'Run a complete page in one shard')
            require(re.fullmatch(r'[a-z0-9-]+', name) and re.fullmatch(r'[0-9a-f]{64}', item['sourceDigest'])
                    and re.fullmatch(r'[0-9a-f]{64}', item['bundleDigest']), 'Invalid page identity')
            pages[name] = {'passed': by_page[name], 'sourceSha256': item['sourceDigest'],
                           'bundleSha256': item['bundleDigest']}
        paths = set()
        shots, sheets = [], []
        for row in data['variants']:
            key, size = row['id'], row['viewport']
            require(key not in seen and expected.get(key) == row['page'], 'Duplicate or unplanned variant')
            seen.add(key)
            require(key == '.'.join((row['page'], row['case'], row['theme'], row['locale'],
                                     f"{size['width']}x{size['height']}"))
                    and re.fullmatch(r'[a-zA-Z0-9_.-]+', key) and row['theme'] in ('light', 'dark')
                    and row['platform'] == 'linux', 'Unexpected Linux variant identity')
            require(row['role'] == 'after' and row['status'] == 'passed' and row['errors'] == []
                    and row['screenshots'], 'Unverified variant')
            themes[row['theme']] += 1
            with_warnings += bool(row['warnings'])
            with_missing += bool(row['hostMissing'])
            missing.update(row['hostMissing'])
            for warning in row['warnings']:
                # Do not export application text, even from synthetic fixtures.
                warnings[next((kind for kind in ('truncated', 'missing') if warning.startswith(kind + ' ')), 'other')] += 1
            for path in row['screenshots']:
                require(re.fullmatch(re.escape(key) + r'/[a-zA-Z0-9_.-]+\.png', path) and path not in paths,
                        'Unexpected or duplicate screenshot')
                paths.add(path)
                shots.append(path)
        require(data['overviews'], 'Missing overview')
        for overview in data['overviews']:
            # The runner records absolute overview names in its private mount namespace.
            path = Path(overview).name
            require(re.fullmatch(r'overview(-\d+)?\.png', path) and path not in paths,
                    'Unexpected or duplicate overview')
            paths.add(path)
            sheets.append(path)
        require(paths == {p.relative_to(root).as_posix() for p in root.rglob('*.png')}, 'Unlisted screenshots')
        # Keep only one shard in flight. map preserves ordering and propagates every decode error.
        images = shots + sheets
        hashes = pool.map(image_digest, [root] * len(images), images)
        for name, value in zip(images, hashes, strict=True):
            if name in sheets:
                overviews.append((sorted(by_page), name, value))
            else:
                pictures.append((name, value))
    require(set(expected) == seen, 'Missing planned variants')
    return {
        'engine': 'electron', 'versions': {name: versions[name] for name in ('electron', 'chrome')},
        'platform': 'linux', 'tree': tree, 'planSha256': manifest_digest(expected.items()),
        'passed': len(seen), 'themes': dict(sorted(themes.items())), 'shards': len(summaries),
        'screenshots': len(pictures), 'screenshotsSha256': manifest_digest(pictures),
        'overviews': len(overviews), 'overviewsSha256': manifest_digest(overviews),
        'variantsWithWarnings': with_warnings, 'warnings': dict(sorted(warnings.items())),
        'variantsWithMissingHostMembers': with_missing, 'distinctMissingHostMembers': len(missing),
        'pages': dict(sorted(pages.items())),
    }


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('plan', type=Path)
    parser.add_argument('summaries', type=Path, nargs='*')
    parser.add_argument('--batch', metavar='N/TOTAL')
    parser.add_argument('--tree')
    parser.add_argument('--workers', type=int, choices=range(1, 9), help='Concurrent PNG readers, default up to 4')
    args = parser.parse_args()
    plan = json.loads(args.plan.read_bytes())
    if args.batch and args.tree and not args.summaries:
        print(' '.join(batch_pages(plan, args.batch, args.tree)))
    elif args.summaries and args.batch is None and args.tree is None:
        print(json.dumps(summarize(plan, args.summaries, workers=args.workers), indent=2))
    else:
        parser.error('Pass complete summaries or --batch N/TOTAL and --tree TREE')
