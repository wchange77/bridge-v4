"""Check the isolated verification gate. Keep TLC states outside the source tree."""
import argparse
import hashlib
import os
from pathlib import Path
import re
import shutil
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[3]
HERE = Path(__file__).resolve().parent
HOME = Path(os.environ.get('TLA_HOME', Path.home()/'.local/share/tla')).expanduser()
JAR = Path(os.environ.get('TLA2TOOLS', HOME/'tla2tools.jar')).resolve()
JAVA = Path(os.environ.get('JAVA', HOME/'jre/bin/java')).resolve()
SHA = '936a262061c914694dfd669a543be24573c45d5aa0ff20a8b96b23d01e050e88'

COVERAGE = (
    'services/workflow/contract.cjs', 'services/workflow/verification.cjs', 'services/workflow/reporter.mjs',
    'services/workflow/plan.cjs', 'services/workflow/commands.cjs', 'services/workflow/scheduler.cjs',
    'services/workflow/native.cjs', 'services/workflow/remote.cjs', 'services/workflow/store.cjs',
    'services/vessel/worker.cjs', '../rust/kernel/src/vessel/runs/mod.rs',
    '../rust/kernel/src/vessel/runs/queue.rs', '../rust/kernel/src/vessel/runs/workflow.rs',
    'tests/workflow/checks/WorkflowGate.tla', 'tests/workflow/checks/WorkflowDependencies.tla',
    'packages/session-core/ledger.cjs', 'packages/session-core/index.cjs',
    'services/messages/ledger.cjs', 'cindy/bridge-personal.patch',
    'tests/workflow/checks/LedgerFirstOpen.tla', 'tests/recovery/ledger.test.cjs',
    'tests/workflow/checks/LedgerRecovery.tla', 'tests/workflow/checks/verify.py',
    'tests/workflow/checks/ProfileBinding.tla', 'packages/session-core/identity.cjs',
    'packages/agent-core/desktop.cjs', 'services/local-runtime/runtime.cjs',
    'plugins/agents/src/worker.cjs', 'plugins/agents/src/resolve.cjs',
    'tests/recovery/journal.test.cjs', 'tests/native/parallel-profiles.test.cjs',
    'tests/native-history-probe.cjs', 'tests/cross-device/runtime-probe.cjs',
    'tests/workflow/checks/ControlPause.tla', 'services/control/guard.cjs',
    'tests/packaged-pair.cjs', 'tests/packaged_summary.py', 'tests/test_packaged_summary.py',
    'tests/workflow/checks/ApprovalGate.tla', 'packages/permissions/index.cjs',
    'packages/agent-core/index.cjs', 'plugins/agents/src/codex-acp.cjs',
    'plugins/agents/src/codex-engine.cjs', 'tests/native/auth-status.test.cjs',
    'tests/contracts/protocol.test.cjs', 'tests/native/driver-fixtures.cjs',
    'plugins/agents/tests/codex.test.cjs',
)

def fingerprints():
    return ''.join(hashlib.sha256((ROOT/name).read_bytes()).hexdigest() + '  ' + name + '\n'
                   for name in COVERAGE)

def run():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--refresh', action='store_true',
                        help='record reviewed source hashes only after all probes and the model pass')
    args = parser.parse_args()
    manifest = HERE/'sources.sha256'
    checked = fingerprints()
    if not args.refresh and manifest.read_text(encoding='ascii') != checked:
        raise ValueError('Source drift. Check the model against the covered functions before refreshing.')
    if not JAR.is_file() or not JAVA.is_file():
        parser.error('Set TLA_HOME to a directory containing tla2tools.jar and jre/bin/java, or set TLA2TOOLS and JAVA')
    if hashlib.sha256(JAR.read_bytes()).hexdigest() != SHA:
        raise ValueError('Expected tla2tools 1.7.4')
    parent = ROOT/'.work'/'qa'
    parent.mkdir(parents=True, exist_ok=True)
    work = Path(tempfile.mkdtemp(dir=parent, prefix='workflow-tlc-'))
    print('TLC results', work, flush=True)
    gate = (
        ('selfReport', 'EvidenceRequired'), ('staleProof', 'EvidenceRequired'),
        ('redeliver', 'UniqueExecution'), ('revoked', 'Authorized'),
        ('retest', 'UniqueExecution'), ('early', 'Ordered'),
        ('wrongBinding', 'EvidenceRequired'), ('witness', 'NoRecovery'), ('fixed', None),
    )
    graph = (
        ('shortJoin', 'JoinAfterBoth'), ('earlyReview', 'ReviewAfterAll'),
        ('lostGrant', 'AuthorizedGraph'), ('badGraph', 'AuthorizedGraph'),
        ('requeue', 'UniqueDispatch'), ('witness', 'NoCompletedRecovery'), ('fixed', None),
    )
    ledger = (
        ('recreate', 'UniqueStart'), ('truncate', 'UniqueStart'), ('loseMarker', 'UniqueStart'),
        ('retryUnknown', 'UniqueStart'), ('discardLock', 'ProtectedTree'),
        ('staleRead', 'ValidStorage'), ('staleWrite', 'ValidStorage'),
        ('witness', 'NoRestoredReceipt'), ('fixed', None),
    )
    opening = (
        ('impatient', 'NoEarlyDenial'), ('takeOver', 'OnlyCreator'),
        ('ignoreIdentity', 'OriginalFile'), ('ignoreSchema', 'OriginalFile'),
        ('witness', 'NoWaitedOpen'), ('fixed', None),
    )
    profile = (
        ('lateProbe', 'CurrentProbe'), ('oldResponse', 'CurrentProbe'),
        ('reuse', 'OriginalProfile'), ('pathOnly', 'SingleWriter'),
        ('staleApproval', 'AuthorizedReply'), ('earlyCheck', 'BoundReview'),
        ('witness', 'NoReviewedOutcome'), ('fixed', None),
    )
    control = (
        ('waitForPoll', 'StoppedOnExpiry'), ('skipKey', 'StoppedOnExpiry'),
        ('hideGap', 'StoppedOnExpiry'), ('oldPaint', 'NewFrame'), ('staleArm', 'NewFrame'),
        ('pollReopens', 'ExplicitArm'), ('lateArm', 'ExplicitArm'), ('keepKeys', 'NoReplay'),
        ('witness', 'NoRearm'), ('fixed', None),
    )
    approval = (
        ('oldTicket', 'OneTicket'), ('secondDecision', 'OneTicket'),
        ('cachedLogin', 'CurrentLogin'), ('lostLogin', 'CurrentLogin'),
        ('reuseProfile', 'SameProfile'), ('lateReplace', 'SameProfile'),
        ('afterCancel', 'ActiveTurn'), ('repeatNative', 'Once'),
        ('witness', 'NeverGranted'), ('fixed', None),
    )
    models = (
        ('ApprovalGate', 'OneTicket ActiveTurn CurrentLogin SameProfile Once', approval),
        ('ControlPause', 'ExplicitArm StoppedOnExpiry NewFrame NoReplay', control),
        ('ProfileBinding', 'CurrentProbe OriginalProfile SingleWriter AuthorizedReply BoundReview', profile),
        ('LedgerFirstOpen', 'OnlyCreator OriginalFile NoEarlyDenial', opening),
        ('LedgerRecovery', 'UniqueStart ValidStorage ProtectedTree', ledger),
        ('WorkflowGate', 'UniqueExecution Authorized Ordered EvidenceRequired', gate),
        ('WorkflowDependencies', 'JoinAfterBoth ReviewAfterAll UniqueDispatch AuthorizedGraph', graph),
    )
    for module, properties, probes in models:
        print(module, flush=True)
        for fault, invariant in probes:
            check_model(work, module, properties, fault, invariant)

    if fingerprints() != checked:
        raise ValueError('Sources changed during the model check')
    if args.refresh:
        manifest.write_text(checked, encoding='ascii', newline='\n')
    print('Matched', len(COVERAGE), 'reviewed inputs')


def check_model(work, module, properties, fault, invariant):
    case = work/module/fault
    case.mkdir(parents=True)
    shutil.copyfile(HERE/(module+'.tla'), case/(module+'.tla'))
    (case/(module+'.cfg')).write_text(
        'SPECIFICATION Spec\nCONSTANT Fault = "' + fault + '"\n'
        f'INVARIANTS {properties}\n'
        + (f'INVARIANT {invariant}\n' if fault == 'witness' else '')
        + 'CHECK_DEADLOCK FALSE\n', encoding='utf8')
    cmd = [str(JAVA), '-Xmx256m', '-XX:+UseParallelGC', '-cp', str(JAR),
           'tlc2.TLC', '-workers', '1', '-seed', '8517', module]
    result = subprocess.run(cmd, cwd=case, text=True, stdout=subprocess.PIPE,
                            stderr=subprocess.STDOUT, timeout=90, check=False)
    text = result.stdout
    (case/'result.log').write_text(text, encoding='utf8')
    if invariant:
        if result.returncode == 0 or f'Invariant {invariant} is violated' not in text:
            raise ValueError(f'Expected {invariant} in {case}/result.log')
        steps = re.findall(r'^State \d+: <(\w+)', text, re.M)
        print(fault, invariant, ' -> '.join(steps), flush=True)
    else:
        if result.returncode or 'Model checking completed. No error has been found.' not in text:
            raise ValueError(f'Cannot certify model in {case}/result.log')
        for line in text.splitlines():
            if 'distinct states found' in line or line.startswith(('The depth', 'Finished in')):
                print(line)


if __name__ == '__main__':
    run()
