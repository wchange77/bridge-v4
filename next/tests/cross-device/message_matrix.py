"""Exercise a synthetic phone, the desktop connector and a direct IM plugin over authorized device paths."""
import argparse
import csv
import hashlib
import itertools
import os
from pathlib import Path
import re
import secrets
import signal
import subprocess
import sys
import tempfile
import time

from task_matrix import (DEVICES, HERE, NAMES, NETWORKS, Peer, Vessel, packed, private_write, require, route, sha)

HEADER = ['发起端', '执行端', '路径', '发起端 Node', '执行端 Node', '原生调用', '会话接续', '重复去重',
          '状态限读', '断网本机完成', '重连追回', '增量同步', 'IM 隔离', '原渠道回执', '撤销手机',
          '撤权拒读写', '撤权拦截排队', '耗时 ms', '消息包 SHA256', '舰艇 SHA256', '夹具 SHA256',
          '模拟 CLI SHA256', '调度脚本 SHA256', '客户端脚本 SHA256', '调度依赖 SHA256']
EXPECTED = [3, 2, 7, 1, 1, 1, 1, 1, 1, 1, 3, 2]


class LoopbackPeer(Peer):
    """Use the exact isolated peer program on two temporary local profiles. Never label these as hardware results."""
    def __init__(self, slot, path, vessel, assets):
        self.slot = slot
        self.key = vessel.keys[slot]
        super().__init__(0, 'loopback', None, path, vessel, assets)
        self.index = slot

    def write(self, msg):
        if 'device' in msg:
            msg = dict(msg, device=DEVICES[self.slot], fixture='bvl_'+self.key)
        super().write(msg)


def test_flow(vessel, peers, source, target):
    def send(op, key=None):
        return peers[source].call(op, target, key)

    def work(op, key=None):
        return peers[target].call(op, source, key)

    synthetic = secrets.token_hex(32)
    stream = send('sender', synthetic)['stream']
    require(re.fullmatch('[a-f0-9]{32}', stream) and stream == work('receiver', synthetic)['stream'], 'room mismatch')
    vessel.generation += 1
    private_write(vessel.root/'vessel-runs.json', dict(schema='crush.run-policy/1', generation=vessel.generation,
                  routes=[dict(member='alice', route=route(source, target), stream=stream)]))
    require(work('accept')['ready'], 'receiver unavailable')
    mobile = send('mobile')
    require(mobile['unique'] == 1 and work('run')['turns'] == 1, 'mobile execution failed')
    desktop = send('desktop')
    require(desktop['read'] == 1 and work('start')['resumed'] == 1 and send('running')['running'],
            'desktop continuation failed')
    vessel.stop()
    require(send('offline')['offline'] == 1, 'temporary service still available')
    retained = work('local')['retained']
    vessel.start()
    recovered = work('recover')['recovered']
    plugin = send('plugin')
    claimed = work('continued')
    cancellation = send('cancel')
    require(cancellation['cancelled'] == 1, 'mobile cancellation not confirmed')
    vessel.authorize()
    denied = send('denied')
    blocked = work('revoked')
    measured = [claimed['turns'], claimed['resumes'], mobile['duplicates'] + plugin['duplicate'],
                desktop['restricted'], retained, recovered, plugin['incremental'], plugin['isolated'],
                cancellation['delivered'], cancellation['revoked'], denied['blocked'], blocked['undispatched']]
    require(measured == EXPECTED, 'incomplete flow')
    return measured


def assets_for(package, digest):
    data = package.read_bytes()
    require(sha(data) == digest, 'package checksum mismatch')
    driver = subprocess.run(['node', '-e', "process.stdout.write(require('./message-driver.cjs').fixtureCodex())"],
                            cwd=HERE, capture_output=True, check=True, timeout=8).stdout
    require(b'thread/resume' in driver and b"home+'/release'" in driver and len(driver) < 16000,
            'unexpected synthetic CLI')
    return dict(peer=packed((HERE/'message-peer.cjs').read_bytes()), codex=packed(driver), bundle=packed(data))


def hashes(assets, binary):
    with binary.open('rb') as handle:
        digest = hashlib.file_digest(handle, 'sha256').hexdigest()
    return [assets['bundle']['hash'], digest, assets['peer']['hash'], assets['codex']['hash'],
            sha(Path(__file__).read_bytes()), sha((HERE/'matrix_host.py').read_bytes()), sha((HERE/'task_matrix.py').read_bytes())]


def run(args):
    require(sys.platform == 'linux', 'run on the Ubuntu test host')
    binary = args.vessel.resolve(strict=True)
    require(binary.is_file() and os.access(binary, os.X_OK), 'expected isolated bridge')
    require(args.output.parent.is_dir() and not args.output.exists(), 'supply a new observation path')
    roles = (None, args.mac, args.desktop, args.laptop)
    scratch = (args.output.parent.resolve(), args.mac_scratch, args.desktop_scratch, args.laptop_scratch)
    if args.loopback:
        require(not any(roles) and not args.path and not any(scratch[1:]), 'loopback takes no machine arguments')
    else:
        require(len(set(roles)) == 4 and all(roles[1:]) and all(scratch[1:]), 'expected three authorized peers')
        require(len(set(args.path or [])) == len(args.path or []), 'duplicate network')
    assets = assets_for(args.package, args.sha256)
    evidence = hashes(assets, binary)
    observations = []
    for network in (['loopback'] if args.loopback else args.path or NETWORKS):
        with tempfile.TemporaryDirectory(prefix='public-messages-', dir=scratch[0]) as temp:
            vessel = Vessel(Path(temp), binary)
            peers = []
            try:
                vessel.start()
                if args.loopback:
                    labels = ['fixture-a', 'fixture-b']
                    for i in range(2):
                        peers.append(LoopbackPeer(i, scratch[0], vessel, assets))
                else:
                    labels = NAMES
                    for i in range(4):
                        peers.append(Peer(i, network, roles[i], scratch[i], vessel, assets))
                    require(len({peer.endpoint for peer in peers}) == 4, 'expected distinct device endpoints')
                for source, target in itertools.permutations(range(len(labels)), 2):
                    started = time.monotonic()
                    measured = test_flow(vessel, peers, source, target)
                    elapsed = round(1000*(time.monotonic() - started))
                    observations.append([labels[source], labels[target], network, peers[source].version,
                                         peers[target].version, *measured, elapsed, *evidence])
                    print(network, source, '->', target, 'OK', elapsed, 'ms', flush=True)
            finally:
                vessel.stop()
                failed = []
                for peer in peers:
                    try:
                        peer.close()
                    except Exception:
                        failed.append(peer.index)
                if failed:
                    reason = 'temporary clients did not close cleanly at slots ' + ','.join(map(str, failed))
                    if sys.exc_info()[0] is None:
                        raise RuntimeError(reason)
                    print('CLEANUP', reason, flush=True)
    with args.output.open('x', encoding='utf8', newline='') as stream:
        writer = csv.writer(stream, delimiter='\t', lineterminator='\n')
        writer.writerow(HEADER)
        writer.writerows(observations)
    print('OK', len(observations), 'message flows')


def interrupted(signum, frame):
    # Unwind the scoped clients and temporary server on an interrupted run.
    raise SystemExit(128 + signum)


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
        parser.add_argument('--'+name, help='already trusted SSH alias')
        parser.add_argument('--'+name+'-scratch', help='temporary folder on the data volume')
    try:
        run(parser.parse_args())
    except Exception as error:
        print('ERROR', str(error)[:118] if isinstance(error, RuntimeError) else type(error).__name__, flush=True)
        raise SystemExit(1)
