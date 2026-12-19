"""Run a three-way trial against two local checkouts using an isolated index and object store."""
import argparse
import csv
import os
import re
import subprocess
import tempfile
from collections import Counter
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
BASE = '3e89db93f0de7f7400e54e945eeb07fbd4836e9a'
BASE_TREE = '8c6ee4ce76c00bffaa052122e8b6040356bb9fc3'
CANDIDATE = '5703027da876b87484cb7f8fc37086b9fae8e332'


def resolution_rows(git, source, original_tree, candidate, revision, resolved_tree, conflicts):
    """Compare the three pinned versions of each conflict, including the executable bit."""
    def entries(repo, ref):
        if not conflicts:
            return {}
        data = git(repo, 'ls-tree', '-r', '-z', ref, '--', *sorted(conflicts))
        files = {}
        for record in data.rstrip(b'\0').split(b'\0') if data else ():
            info, path = record.decode('utf8').split('\t', 1)
            mode, kind, digest = info.split()
            if kind != 'blob' or path not in conflicts:
                raise ValueError('Unexpected merge object')
            files[path] = mode + '/' + digest
        return files

    old = entries(source, original_tree)
    new = entries(candidate, revision)
    actual = entries(candidate, resolved_tree)
    for name in sorted(conflicts):
        before, upstream, result = old.get(name), new.get(name), actual.get(name)
        status = ('已移除' if not result else '与新上游一致' if result == upstream
                  else '与原派生版一致' if result == before else '派生版调整')
        yield (name, status, before or '-', upstream or '-', result or '-')


def trial(upstream, source, evidence=None, candidate_revision=CANDIDATE, resolution=None):
    def git(repo, *args, env=None):
        return subprocess.check_output(['git', '-C', str(repo), *args], env=env)

    prepared = (ROOT / 'cindy/prepare.mjs').read_text(encoding='utf8')
    pinned = {name: re.search(r"const " + name + r" = '([a-f0-9]{40})';", prepared)[1]
              for name in ('revision', 'expectedTree')}
    base = git(source, 'rev-parse', 'HEAD').decode().strip()
    verified = {BASE: BASE_TREE, pinned['revision']: pinned['expectedTree']}
    if base not in verified or not re.fullmatch('[a-f0-9]{40}', candidate_revision) or git(
            upstream, 'rev-parse', 'HEAD').decode().strip() != candidate_revision:
        raise RuntimeError('Unexpected base or candidate')
    if git(source, 'diff', '--name-only'):
        raise RuntimeError('Unstaged host changes must be checked separately')
    tree = git(source, 'write-tree').decode().strip()
    if tree != verified[base]:
        raise RuntimeError('Use the verified source tree')
    with tempfile.TemporaryDirectory(dir=ROOT / '.work', prefix='compat-') as tmp:
        work = Path(tmp)
        objects = work / 'objects'
        objects.mkdir()
        env = {**os.environ, 'GIT_INDEX_FILE': str(work / 'index'), 'GIT_OBJECT_DIRECTORY': str(objects),
               'GIT_ALTERNATE_OBJECT_DIRECTORIES': os.pathsep.join(
                   git(r, 'rev-parse', '--path-format=absolute', '--git-path', 'objects').decode().strip()
                   for r in (upstream, source)), 'GIT_LFS_SKIP_SMUDGE': '1', 'GIT_TERMINAL_PROMPT': '0'}
        git(upstream, 'read-tree', 'HEAD', env=env)
        patch = work / 'candidate.patch'
        with patch.open('wb') as stream:
            subprocess.run(['git','-C',str(source),'diff','--no-ext-diff','--binary','--full-index',
                            '--cached','HEAD'],stdout=stream,check=True)
        run = subprocess.run(['git','-C',str(upstream),'apply','--cached','--3way',str(patch)],
                             capture_output=True,env=env)
        def changed(*args):
            return set(git(upstream, 'diff','--cached','--name-only',*args,env=env).decode().splitlines())
        conflicts = changed('--diff-filter=U')
        if run.returncode != int(bool(conflicts)) or b'error:' in run.stderr:
            raise RuntimeError('Trial failed before a complete merge index could be prepared')
        touched = set(git(source,'diff','--cached','--name-only','HEAD').decode().splitlines())
        applied = changed()
        if not conflicts <= applied <= touched:
            raise RuntimeError('Unexpected merge path')
        rows = []
        for file in sorted(touched):
            group = ('历史' if '/session-import/' in file else '界面' if '/renderer/' in file
                     else '引擎' if '/maker-core/' in file else '资源' if file.endswith('.png')
                     else '宿主')
            status = '需人工合并' if file in conflicts else '已自动合并' if file in applied else '候选已有'
            rows.append((group,status,file))
        if resolution:
            if candidate_revision != pinned['revision'] or git(upstream, 'diff', '--name-only'):
                raise RuntimeError('Resolution needs the current prepared checkout without unstaged changes')
            resolved_tree = git(upstream, 'write-tree').decode().strip()
            if resolved_tree != pinned['expectedTree']:
                raise RuntimeError('Resolution needs the verified derivative tree')
            resolved = list(resolution_rows(git, source, tree, upstream, candidate_revision, resolved_tree, conflicts))
            with resolution.open('x', encoding='utf8', newline='') as out:
                writer = csv.writer(out, delimiter='\t', lineterminator='\n')
                writer.writerow(['相对路径', '最终差异', '原派生版模式与对象', '新上游模式与对象', '当前模式与对象'])
                writer.writerows(resolved)
            print(resolved_tree, len(resolved), dict(Counter(row[1] for row in resolved)))
        if evidence:
            with evidence.open('x', encoding='utf8',newline='') as out:
                writer=csv.writer(out,delimiter='\t',lineterminator='\n')
                writer.writerow(['范围','三方合并结果','相对路径'])
                writer.writerows(rows)
        print(tree, len(rows), dict(Counter(row[1] for row in rows)))
        return conflicts


if __name__ == '__main__':
    parser=argparse.ArgumentParser()
    parser.add_argument('--source',type=Path,default=ROOT/'.work/cindy',
                        help='Verified 0.6.0 checkout by default, or the current prepared source')
    parser.add_argument('--candidate',type=Path,default=ROOT/'.work/cindy-065')
    parser.add_argument('--candidate-revision',default=CANDIDATE,
                        help='Full expected commit of the new upstream checkout')
    parser.add_argument('--report',type=Path)
    parser.add_argument('--resolution',type=Path,
                        help='Compare conflicting files in the current verified checkout with both sources')
    args=parser.parse_args()
    trial(args.candidate.resolve(),args.source.resolve(),args.report,args.candidate_revision,args.resolution)
