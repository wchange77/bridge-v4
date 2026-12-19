"""Measure authorized terminal and screen flows through a temporary private test vessel.

Use --loopback first. A physical run uses the same pinned SSH endpoints as the
task tests. Never read a desktop, inject OS input, or open a shell on a peer.
"""
import argparse
import csv
import hashlib
import itertools
import os
from pathlib import Path
import re
import signal
import socket
import sys
import tempfile
import time

from control_assets import surface
from message_matrix import LoopbackPeer
from task_matrix import HERE, NETWORKS, NAMES, OS, Peer, Vessel, packed, private_write, require, route, sha

FLOWS = {'terminal': '远程终端', 'screen': '整屏控制'}
HEADER = ['发起端', '执行端', '路径', '业务', '发起端 Node', '执行端 Node', '传输', '介质',
          '双方确认', '呈现核对', '输入回显', '冻结释放', '批准文件字节', '断网拒绝', '新密钥配对',
          '原会话', '旧画面拒绝', '重连回显', '撤权拒绝', '拒绝重新附着', '耗时 ms',
          '远控包 SHA256', '舰艇 SHA256', '夹具 SHA256', '调度脚本 SHA256', '客户端脚本 SHA256',
          '调度依赖 SHA256', '本地夹具 SHA256', '介质脚本 SHA256', '发起端介质 SHA256', '执行端介质 SHA256']


def authorize(vessel, source=None, target=None, kind=None):
    vessel.generation += 1
    rows = []
    if kind:
        for scope in ([kind,'files'] if kind == 'screen' else [kind]):
            rows.append(dict(member='alice', route=dict(route(source, target), source=scope)))
    private_write(vessel.root/'vessel-control.json',
                  dict(schema='crush.control-policy/1', generation=vessel.generation, routes=rows))


def flow(vessel, peers, source, target, kind):
    authorize(vessel, source, target, kind)

    def viewer(command, data=None):
        return peers[source].call(command, target, data)

    def host(command, data=None):
        return peers[target].call(command, source, data)

    prior = None
    paired = presented = offline = rekey = retained = rejected = released = size = 0
    deliveries = []
    for step in (1,2):
        options = dict(source=kind, resume=step == 2)
        opened = host('offer', options)
        joined = viewer('join', options)
        require(joined['target'] == opened['target'] and re.fullmatch('[a-f0-9]{32}', opened['target']), 'wrong surface')
        code = host('code')['code']
        require(code == joined['code'] and re.fullmatch('[0-9A-F]{10}', code), 'short codes do not match')
        require(not viewer('confirm', code)['active'] and host('confirm', code)['active'], 'consent check failed')
        paired += 1
        require(viewer('ready')['ready'], 'early input')
        if prior:
            rekey = int(code != prior[0])
            retained = int(opened['target'] == prior[1])
            rejected = 1  # ready also verified that the old proof can no longer arm
            require(rekey and retained, 'no new key or lost original surface')
        prior = (code, opened['target'])
        require(host('picture')['count'] == step-1 and not viewer('show')['armed'], 'unexpected initial frame')
        require(viewer('arm')['arming'] and host('enable')['armed'], 'could not arm input')
        require(host('picture')['count'] == step-1 and viewer('show')['armed'], 'no armed frame')
        require(viewer('input')['stage'] == step and host('consume')['count'] == step, 'missing input')
        require(host('picture')['count'] == step and viewer('show')['stage'] == step, 'missing updated frame')
        presented += 3
        deliveries.append(1)
        if step == 1:
            if kind == 'screen':
                frozen = host('freeze')
                require(frozen['polls'] >= 3 and viewer('stale')['paused'], 'frozen picture accepted input')
                released = frozen['releases']
                require(host('drain')['discarded'], 'stale input reached framebuffer')
                require(viewer('offer-file')['offered'] and host('accept-file')['allowed'], 'file rejected')
                require(viewer('pump')['state'] == 'sending', 'missing approval')
                for _ in range(2):
                    viewer('pump')
                    transfer = host('pump')
                require(transfer['state'] == 'received', 'missing public sample file')
                size = host('collect')['size']
                viewer('pump')
                require(size == 32768, 'wrong sample size')
            vessel.stop()
            # The namespace supervisor can exit before the child socket closes.
            for _ in range(100):
                with socket.socket() as channel:
                    channel.settimeout(0.2)
                    if channel.connect_ex(('127.0.0.1', vessel.port)) != 0:
                        break
                time.sleep(0.01)
            else:
                raise RuntimeError('isolated vessel did not release its listener')
            for actor in (viewer,host):
                result = actor('offline')
                require(result['blocked'] and result['count'] == 1, 'disconnect allowed work')
                offline += 1
            vessel.start()

    authorize(vessel)
    revoked = 0
    for actor in (viewer,host):
        result = actor('revoked')
        require(result['blocked'] and result['count'] == 2, 'access survived revoke')
        revoked += 1
    return [paired, presented, deliveries[0], released, size, offline, rekey, retained, rejected, deliveries[1], revoked, revoked]


def digests(package, binary):
    with binary.open('rb') as handle:
        digest = hashlib.file_digest(handle, 'sha256').hexdigest()
    return [package['hash'], digest] + [sha((HERE/name).read_bytes()) for name in (
        'control-peer.cjs','control_matrix.py','matrix_host.py','task_matrix.py','message_matrix.py','control_assets.py')]


def run(args):
    require(sys.platform == 'linux', 'run on the Ubuntu test host')
    binary = args.vessel.resolve(strict=True)
    require(binary.is_file() and os.access(binary,os.X_OK), 'expected isolated bridge')
    require(args.output.parent.is_dir() and not args.output.exists(), 'supply a new observation path')
    roles = (None,args.mac,args.desktop,args.laptop)
    scratch = (args.output.parent.resolve(),args.mac_scratch,args.desktop_scratch,args.laptop_scratch)
    if args.loopback:
        require(not any(roles) and not args.path and not any(scratch[1:]), 'loopback takes no machine arguments')
    else:
        require(len(set(roles)) == 4 and all(roles[1:]) and all(scratch[1:]), 'expected three authorized peers')
        require(len(set(args.path or [])) == len(args.path or []), 'duplicate network')
    package = packed(args.package.read_bytes())
    require(package['hash'] == args.sha256, 'wrong control package')
    evidence = digests(package,binary)
    labels = ('fixture-a','fixture-b') if args.loopback else NAMES
    assets = [dict(bundle=package, peer=packed((HERE/'control-peer.cjs').read_bytes()),
                   surface=packed(surface('linux' if args.loopback else OS[slot]))) for slot in range(len(labels))]
    observations = []
    for network in (['loopback'] if args.loopback else args.path or NETWORKS):
        with tempfile.TemporaryDirectory(prefix='public-control-', dir=scratch[0]) as temp:
            vessel = Vessel(Path(temp),binary)
            peers = []
            try:
                vessel.start()
                for i, payload in enumerate(assets):
                    peer = (LoopbackPeer(i,scratch[0],vessel,payload) if args.loopback else
                            Peer(i,network,roles[i],scratch[i],vessel,payload))
                    peers.append(peer)
                if not args.loopback:
                    require(len({p.endpoint for p in peers}) == 4, 'expected distinct endpoints')
                for source,target in itertools.permutations(range(len(labels)),2):
                    for kind, name in FLOWS.items():
                        start = time.monotonic()
                        measured = flow(vessel, peers, source, target, kind)
                        elapsed = round(1000*(time.monotonic()-start))
                        medium = '合成 JPEG 与模拟键鼠' if kind == 'screen' else (
                            'ConPTY 固定回显' if not args.loopback and OS[target] == 'win32' else 'PTY 固定回显')
                        observations.append([labels[source],labels[target],network,name,peers[source].version,
                            peers[target].version,'加密中继',medium,*measured,elapsed,*evidence,
                            assets[source]['surface']['hash'],assets[target]['surface']['hash']])
                        print(network,source,'->',target,kind,'OK',elapsed,'ms',flush=True)
            finally:
                vessel.stop()
                failed = []
                for peer in peers:
                    try:
                        peer.close()
                    except Exception:
                        failed.append(str(peer.index)+' (exit '+str(peer.proc.returncode)+')')
                if failed:
                    reason = 'temporary clients did not close cleanly at slots '+','.join(map(str,failed))
                    if sys.exc_info()[0] is None:
                        raise RuntimeError(reason)
                    print('CLEANUP',reason,flush=True)
    with args.output.open('x',encoding='utf8',newline='') as out:
        writer = csv.writer(out,delimiter='\t',lineterminator='\n')
        writer.writerow(HEADER)
        writer.writerows(observations)
    print('OK',len(observations),'control flows')


def interrupted(signum, frame):
    raise SystemExit(128+signum)


if __name__ == '__main__':
    signal.signal(signal.SIGTERM,interrupted)
    os.umask(0o077)
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--loopback', action='store_true')
    parser.add_argument('--vessel', type=Path, required=True)
    parser.add_argument('--package', type=Path, required=True)
    parser.add_argument('--sha256',required=True)
    parser.add_argument('--output', type=Path,required=True)
    parser.add_argument('--path',action='append',choices=NETWORKS)
    for name in ('mac','desktop','laptop'):
        parser.add_argument('--'+name,help='already trusted SSH alias')
        parser.add_argument('--'+name+'-scratch',help='temporary folder on the data volume')
    try:
        run(parser.parse_args())
    except Exception as error:
        print('ERROR',str(error)[:118] if isinstance(error,RuntimeError) else type(error).__name__,flush=True)
        raise SystemExit(1)
