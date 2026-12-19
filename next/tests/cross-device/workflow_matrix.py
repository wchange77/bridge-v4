"""Rotate four public lab clients through engineering roles. No real account, project, model or deployment."""
import argparse
import csv
import hashlib
import os
from pathlib import Path
import re
import signal
import subprocess
import sys
import tempfile
import time

from task_matrix import HERE, NAMES, NETWORKS, Peer, Vessel, packed, private_write, require, route, sha
from message_matrix import LoopbackPeer, interrupted

HEADER = ['调度端', '执行端', '路径', '调度端 Node', '执行端 Node', '首轮职责', '一致提交',
          '只读调用', '会话独立', '并行汇合', '断线完成', '按原号追回', '撤权阻止执行', '首轮投递失联查回',
          '实测回执数', '整组耗时 ms', '工作流包 SHA256', '舰艇 SHA256', '执行夹具 SHA256', '模拟 CLI SHA256',
          '调度脚本 SHA256', '引导脚本 SHA256', '通信依赖 SHA256', '本地夹具依赖 SHA256']


def assets_for(package, digest):
    data = package.read_bytes()
    require(sha(data) == digest, 'workflow checksum mismatch')
    driver = subprocess.run(['node', '-e', "process.stdout.write(require('./workflow-fixture.cjs').codexBody())"],
                            cwd=HERE, capture_output=True, check=True, timeout=12).stdout
    require(len(driver) < 20000 and b"home+'/release'" in driver and b'hold-workflow' in driver
            and b'only-codex-saw-this' in driver, 'unexpected synthetic CLI')
    return dict(peer=packed((HERE/'workflow-matrix-peer.cjs').read_bytes()), codex=packed(driver), bundle=packed(data))


def hashes(assets, binary):
    with binary.open('rb') as handle:
        digest = hashlib.file_digest(handle, 'sha256').hexdigest()
    return [assets['bundle']['hash'], digest, assets['peer']['hash'], assets['codex']['hash'],
            sha(Path(__file__).read_bytes()), sha((HERE/'matrix_host.py').read_bytes()),
            sha((HERE/'task_matrix.py').read_bytes()), sha((HERE/'message_matrix.py').read_bytes())]


def authorize(vessel, source, recipients):
    vessel.generation += 1
    private_write(vessel.root/'vessel-workflows.json', dict(schema='crush.workflow-policy/1',
                  generation=vessel.generation, routes=[dict(member='alice', route=route(source, t)) for t in recipients]))


def exercise(vessel, peers, labels, network, source):
    start = time.monotonic()
    targets = [(source+i) % 4 for i in (1, 2, 3)]
    primary = targets[0]

    def lead(op):
        return peers[source].call(op, primary)

    def work(index, op):
        return peers[index].call(op, source)

    authorize(vessel, source, targets)
    initial = [work(i, 'receive') for i in targets]
    require(all(r['ready'] for r in initial), 'native CLI unavailable')
    first = lead('lead')
    require(first['queried'] == 1 and re.fullmatch('[a-f0-9]{40}', first['head'])
            and all(r['head'] == first['head'] for r in initial), 'checkout mismatch')
    require(work(primary, 'execute')['once'] == 1, 'primary did not complete')
    require(lead('parallel')['branches'] == 2, 'branch fanout missing')
    for i in targets[1:]:
        require(work(i, 'execute')['once'] == 1, 'verification not unique')
    review = lead('review')
    require(review['unique'] == 4 and review['tested'] == 2, 'review lacks independent test receipts')
    for i in targets:
        require(work(i, 'hold')['ready'], 'missing test barrier')
    require(lead('queue')['pending'] == 3, 'missing parallel assignments')
    for i in targets:
        require(work(i, 'launch')['running'] == 1, 'native turn not started')
    require(lead('started')['running'] == 3, 'branches not concurrently active')
    vessel.stop()
    for i in targets:
        require(work(i, 'offline')['local'] == 1, 'offline receipt missing')
    require(lead('uncertain')['unknown'] == 3, 'uncertain outcome changed')
    vessel.start()
    for i in targets:
        require(work(i, 'restore')['restored'] == 1, 'worker did not recover')
    recovered = lead('recover')
    require(recovered['recovered'] == 3 and recovered['tested'] == 3, 'lost test receipt or duplicate after recovery')
    require(lead('queue')['pending'] == 3, 'pending assignments missing')
    authorize(vessel, source, [])
    for i in targets:
        stopped = work(i, 'revoked')
        require(stopped['turns'] == 2 and stopped['blocked'] == 1, 'revoked worker processed an assignment')
    require(lead('denied')['held'] == 3, 'revoked lead replayed an assignment')
    elapsed = round(1000*(time.monotonic()-start))
    print(network, source, '3 directions OK', elapsed, 'ms', flush=True)
    return [[labels[source], labels[i], network, peers[source].version, peers[i].version,
             '执行' if i == primary else '验证', first['head'], 2, 1, 1, 1, 1, 1, int(i == primary), 1 if i == primary else 2, elapsed] for i in targets]


def run(args):
    require(sys.platform == 'linux', 'run on the Ubuntu test host')
    binary = args.vessel.resolve(strict=True)
    require(binary.is_file() and os.access(binary, os.X_OK), 'expected isolated bridge')
    require(args.output.parent.is_dir() and not args.output.exists(), 'supply a fresh output file')
    roles = (None, args.mac, args.desktop, args.laptop)
    scratch = (args.output.parent.resolve(), args.mac_scratch, args.desktop_scratch, args.laptop_scratch)
    if args.loopback:
        require(not any(roles) and not args.path and not any(scratch[1:]), 'loopback takes no machine arguments')
    else:
        require(len(set(roles)) == 4 and all(roles[1:]) and all(scratch[1:]), 'expected three authorized peers')
        require(len(set(args.path or [])) == len(args.path or []), 'duplicate network')
    assets = assets_for(args.package, args.sha256)
    evidence = hashes(assets, binary)
    rows = []
    for network in ['loopback'] if args.loopback else (args.path or NETWORKS):
        with tempfile.TemporaryDirectory(prefix='public-vessel-', dir=scratch[0]) as temp:
            vessel = Vessel(Path(temp), binary)
            clients = []
            try:
                vessel.start()
                labels = [f'模拟端 {i+1}' for i in range(4)] if args.loopback else NAMES
                for i in range(4):
                    client = LoopbackPeer(i, scratch[0], vessel, assets) if args.loopback else \
                        Peer(i, network, roles[i], scratch[i], vessel, assets)
                    clients.append(client)
                    print(network, labels[i], 'connected', client.version, flush=True)
                require(args.loopback or len({p.endpoint for p in clients}) == 4, 'expected four distinct endpoints')
                for source in range(4):
                    rows.extend(exercise(vessel, clients, labels, network, source))
            finally:
                vessel.stop()
                failed = []
                for peer in clients:
                    try:
                        peer.close()
                    except Exception:
                        failed.append(peer.index)
                if failed:
                    if sys.exc_info()[0] is None:
                        raise RuntimeError('temporary clients did not close cleanly')
                    print('CLEANUP', len(failed), 'test clients did not exit normally', flush=True)
    with args.output.open('x', encoding='utf8', newline='') as stream:
        writer = csv.writer(stream, delimiter='\t', lineterminator='\n')
        writer.writerow(HEADER)
        writer.writerows(row+evidence for row in rows)
    print('OK', len(rows), 'workflow paths')


if __name__ == '__main__':
    signal.signal(signal.SIGTERM, interrupted)
    os.umask(0o077)
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--loopback', action='store_true')
    parser.add_argument('--vessel', type=Path, required=True)
    parser.add_argument('--package', type=Path, required=True)
    parser.add_argument('--sha256', required=True)
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--path', action='append', choices=NETWORKS)
    for name in ('mac', 'desktop', 'laptop'):
        parser.add_argument('--'+name, help='existing trusted SSH alias')
        parser.add_argument('--'+name+'-scratch', help='temporary directory on a data volume')
    try:
        run(parser.parse_args())
    except Exception as error:
        print('ERROR', str(error)[:118] if isinstance(error, RuntimeError) else type(error).__name__, flush=True)
        raise SystemExit(1)
