"""Run the 12 directed synthetic task flows over already authorized private SSH paths.

No deployment or persistent forwarding. This script runs on the Ubuntu test host.
Only explicit SSH aliases, a verified package and the temporary public fixtures are used.
"""
import argparse
import base64
import csv
import hashlib
import ipaddress
import itertools
import json
import os
from pathlib import Path
import queue
import re
import secrets
import subprocess
import sys
import tempfile
import threading
import time

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
NAMES = ('Ubuntu', 'macOS', 'Windows 台式机', 'Windows 笔记本')
OS = ('linux', 'darwin', 'win32', 'win32')
NETWORKS = ('LAN', 'Tailscale')
DEVICES = tuple('station-' + ch for ch in 'abcd')
TAIL = ipaddress.ip_network('100.64.0.0/10')
LOCAL = [ipaddress.ip_network(x) for x in ('10.0.0.0/8', '172.16.0.0/12', '192.168.0.0/16')]
SSH = ['ssh', '-T', '-o', 'BatchMode=yes', '-o', 'StrictHostKeyChecking=yes', '-o', 'UpdateHostKeys=no',
       '-o', 'ControlPath=none', '-o', 'ConnectTimeout=8', '-o', 'ServerAliveInterval=10',
       '-o', 'ServerAliveCountMax=3', '-o', 'ForwardAgent=no', '-o', 'ForwardX11=no']
IP_CHECK = b"""
import os,shutil,subprocess
binary=shutil.which('tailscale') or next((p for p in (
    '/Applications/Tailscale.app/Contents/MacOS/Tailscale', '/opt/homebrew/bin/tailscale',
    '/usr/local/bin/tailscale') if os.access(p,os.X_OK)),None)
result=subprocess.run([binary,'ip','-4'],capture_output=True,timeout=6,check=True)
print('TAIL',result.stdout.decode().strip())
"""


def require(ok, reason):
    if not ok:
        raise RuntimeError(reason)


def sha(data):
    return hashlib.sha256(data).hexdigest()


def packed(data):
    require(len(data) <= 1_000_000 and b'BEGIN PRIVATE KEY' not in data
            and b'.codex-bridge-clean' not in data
            and not re.search(rb'(?i)[\\/](?:home|users)[\\/]', data), 'unexpected artifact')
    return dict(data=base64.b64encode(data).decode(), hash=sha(data))


def private_write(path, body):
    tmp = path.with_suffix('.' + secrets.token_hex(8))
    with tmp.open('x', encoding='utf8') as out:
        json.dump(body, out)
    tmp.replace(path)


def route(source, target):
    return dict(project='demo', repo='demo', source='codex', **{'from': DEVICES[source], 'to': DEVICES[target]})


def line(stream, prefix, seconds=15):
    messages = queue.Queue(1)

    def read():
        try:
            for raw in iter(stream.readline, b''):
                if raw.startswith(prefix):
                    messages.put(raw[len(prefix):].decode().strip())
                    return
        except (OSError, ValueError):
            pass
        messages.put(None)
    threading.Thread(target=read, daemon=True).start()
    try:
        value = messages.get(timeout=seconds)
    except queue.Empty:
        raise RuntimeError('peer timeout') from None
    require(value is not None, 'peer exited')
    return value


class Vessel:
    def __init__(self, directory, binary):
        self.root, self.binary, self.port, self.proc = directory, binary, 0, None
        self.keys = [secrets.token_urlsafe(32) for _ in DEVICES]
        self.generation = 0
        (directory/'members').mkdir()
        private_write(directory/'config.json', dict(bind='127.0.0.1', vessel_host_health=False,
                      vessel_git_root='/state/public-git', vessel_shared_root='/state/public-shared'))
        private_write(directory/'members/members.json', dict(version=1, members={'alice': dict(status='active', role='member')},
                      projects={'demo': {'repo': 'demo', 'added': 1}}, grants={'alice': {'demo': 'handback'}}))
        rows = {}
        for device, key in zip(DEVICES, self.keys):
            digest = sha(('bvl_' + key).encode())
            rows[digest] = dict(id=digest[:12], member='alice', device=device, created=time.time()-1, exp=time.time()+1800)
        private_write(directory/'members/sessions.json', dict(sessions={}, tokens=rows))
        self.authorize()

    def authorize(self, pair=None):
        self.generation += 1
        routes = [dict(member='alice', route=route(*pair))] if pair else []
        private_write(self.root/'vessel-runs.json', dict(schema='crush.run-policy/1',
                      generation=self.generation, routes=routes))

    def start(self):
        require(self.proc is None, 'duplicate service')
        args = ['bwrap', '--unshare-all', '--share-net', '--die-with-parent', '--new-session', '--clearenv',
                '--ro-bind', '/usr', '/usr', '--ro-bind', '/etc', '/etc', '--symlink', 'usr/bin', '/bin',
                '--symlink', 'usr/lib', '/lib', '--symlink', 'usr/lib64', '/lib64', '--dev', '/dev', '--proc', '/proc',
                '--tmpfs', '/tmp', '--tmpfs', '/home/test', '--tmpfs', '/app', '--tmpfs', '/run',
                '--ro-bind', str(self.binary), '/opt/bridge', '--bind', str(self.root), '/state',
                '--setenv', 'HOME', '/home/test', '--setenv', 'LANG', 'C.UTF-8', '--setenv', 'PATH', '/usr/bin:/bin',
                '--chdir', '/home/test', '--', '/opt/bridge', '--app', '/app', '--state', '/state',
                '--profile', 'vessel', '--port', str(self.port)]
        self.proc = subprocess.Popen(args, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)
        address = line(self.proc.stderr, '舰艇内核运行在 http://127.0.0.1:'.encode())
        port = int(address.split()[0])
        require(1024 <= port < 65536 and self.port in (0, port), 'unexpected vessel port')
        self.port = port

    def stop(self):
        if self.proc is not None:
            self.proc.terminate()
            try:
                self.proc.wait(timeout=6)
            except subprocess.TimeoutExpired:
                self.proc.kill()
                self.proc.wait(timeout=5)
            self.proc.stderr.close()
            self.proc = None


def connection(alias, network, python):
    require(re.fullmatch('[a-zA-Z][a-zA-Z0-9_-]{0,42}', alias), 'invalid SSH alias')
    cfg = subprocess.run(['ssh', '-G', alias], check=True, capture_output=True, timeout=6).stdout.decode().splitlines()
    host = next(row.split()[1] for row in cfg if row.startswith('hostname '))
    require(any(ipaddress.ip_address(host) in x for x in LOCAL), 'expected a private LAN binding')
    require(not any(row.startswith(('proxycommand ', 'proxyjump ', 'localforward ', 'remoteforward ', 'dynamicforward '))
                    for row in cfg), 'use a plain, already trusted SSH alias')
    if network == 'LAN':
        return SSH, host
    result = subprocess.run(SSH + [alias, python+' -'], input=IP_CHECK, capture_output=True, timeout=18, check=True)
    target = next(s.split()[1] for s in result.stdout.decode().splitlines() if s.startswith('TAIL '))
    peers = json.loads(subprocess.run(['tailscale','status','--json'], check=True, capture_output=True,
                                      timeout=8).stdout)['Peer'].values()
    require(ipaddress.ip_address(target) in TAIL and any(p['Online'] and target in p['TailscaleIPs'] for p in peers),
            'Tailscale peer unavailable')
    # The same pinned host key must validate over both private networks.
    return SSH + ['-o', 'HostKeyAlias='+host, '-o', 'HostName='+target], target


class Peer:
    def __init__(self, index, network, alias, scratch, vessel, assets):
        self.index = index
        self.proc = None
        if index == 0:
            cmd = [sys.executable, '-B', str(HERE/'matrix_host.py')]
            expected = 'local'
        else:
            python = '/usr/bin/python3 -B' if index == 1 else 'python -X utf8 -B'
            args, expected = connection(alias, network, python)
            cmd = args + ['-o', 'ExitOnForwardFailure=yes', '-R', '127.0.0.1:0:127.0.0.1:'+str(vessel.port), alias,
                          python+' -c "import sys;exec(bytes.fromhex(sys.stdin.buffer.readline().decode()))"']
        try:
            p = self.proc = subprocess.Popen(cmd, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
            if index:
                p.stdin.write((HERE/'matrix_host.py').read_bytes().hex().encode()+b'\n')
                p.stdin.flush()
            require(line(p.stdout, b'BOOT ') == expected, 'actual SSH path did not match the requested path')
            port = vessel.port if not index else int(line(p.stderr, b'Allocated port ').split()[0])
            self.write(dict(assets, port=port, fixture='bvl_'+vessel.keys[index], scratch=str(scratch), device=DEVICES[index]))
            result = self.read()
            if result.get('ok') is False:
                kind=str(result.get('reason',''))
                pos=str(result.get('source',''))
                if re.fullmatch('[a-zA-Z_]{1,42}',kind) and pos.isdecimal():
                    raise RuntimeError(f'{NAMES[index]} fixture {kind} at {pos}')
            require(result.get('os') == OS[index] and re.fullmatch(r'\d+\.\d+\.\d+',result.get('node','')),
                    'wrong testing OS or incomplete test environment')
            self.version = result['node']
            self.endpoint = expected
        except BaseException:
            self.close(force=True)
            raise

    def write(self, msg):
        self.proc.stdin.write(json.dumps(msg, separators=(',',':')).encode()+b'\n')
        self.proc.stdin.flush()

    def read(self):
        return json.loads(line(self.proc.stdout,b'MATRIX ',40))

    def call(self, command, peer, key=None):
        self.write(dict(command=command, peer=DEVICES[peer], id=key))
        result = self.read()
        if result.get('ok') is not True:
            code = str(result.get('reason',''))
            safe = code if re.fullmatch('[a-z ]{1,28}',code) else 'failure'
            pos = str(result.get('source',''))
            raise RuntimeError(f'{NAMES[self.index]} {command} {safe} at {pos if pos.isdecimal() else "-"}')
        return result

    def close(self, force=False):
        p = self.proc
        if not p:
            return
        try:
            if p.poll() is None:
                if not force:
                    self.write(dict(command='close'))
                p.stdin.close()
                p.wait(timeout=12)
        except (OSError, subprocess.TimeoutExpired):
            p.terminate()
            try:
                p.wait(timeout=8)
            except subprocess.TimeoutExpired:
                p.kill()
                p.wait()
        finally:
            for stream in (p.stdin, p.stdout, p.stderr):
                stream.close()
        if not force:
            require(p.returncode == 0, 'peer failed to close')


def flow(vessel, peers, source, target):
    vessel.authorize((source,target))
    def send(op, key=None):
        return peers[source].call(op, target, key)
    def work(op, key=None):
        return peers[target].call(op, source, key)
    require(work('accept')['ready'] is True, 'receiver is not ready')
    first = send('submit')
    require(first['accepted'] == first['duplicate'] == 1, 'submission not idempotent')
    require(work('run')['turns'] == 1 and send('done',first['id'])['done'], 'normal receipt missing')
    second = send('hold')
    require(second['id'] != first['id'] and work('started')['started'] and send('running')['running'], 'turn did not start')
    vessel.stop()
    require(send('offline')['unreachable'], 'application path was not interrupted')
    local = work('finish-offline',second['id'])
    require(local['local'] == 1 and local['delivered'] == 0, 'local recovery did not retain the turn')
    vessel.start()
    recovery = work('resume')
    require(recovery['recovered'] == 1, 'worker recovery missing')
    result = send('receipt',second['id'])
    require(result['queried'] == result['duplicate'] == 1, 'reconnect did not use original id')
    require(send('queue')['queued'], 'no pending task')
    vessel.authorize()
    denied = send('denied')
    revoked = work('revoked')
    require(denied['blocked'] == 2 and revoked['undispatched'] == 1 and revoked['turns'] == 2, 'revocation failed')
    return [revoked['turns'], first['duplicate'] + result['duplicate'], local['local'],
            recovery['recovered'], denied['blocked'], revoked['undispatched']]


def verify_files(args):
    binary = args.vessel.resolve(strict=True)
    require(binary.is_file() and os.access(binary, os.X_OK), 'expected isolated Rust test build')
    with binary.open('rb') as stream:
        service_hash = hashlib.file_digest(stream,'sha256').hexdigest()
    package = args.package.read_bytes()
    require(sha(package) == args.sha256, 'package checksum mismatch')
    fake = subprocess.run(['node', '-e', "process.stdout.write(require('./vessel-fixture.cjs').syntheticCodex())"],
                          cwd=HERE,capture_output=True,check=True,timeout=8).stdout
    require(b'home+\'/release\'' in fake and len(fake)<16000, 'bad synthetic CLI')
    assets = dict(peer=packed((HERE/'matrix-peer.cjs').read_bytes()), codex=packed(fake), bundle=packed(package))
    return binary, service_hash, assets


def main(args):
    require(sys.platform=='linux', 'run on the Ubuntu test host')
    binary, server_hash, assets = verify_files(args)
    harness = sha(Path(__file__).read_bytes())
    host = sha((HERE/'matrix_host.py').read_bytes())
    require(len({args.mac, args.desktop, args.laptop}) == 3, 'expected three distinct SSH aliases')
    require(not args.output.exists(), 'expected a new output path')
    roles = (None, args.mac, args.desktop, args.laptop)
    require(len(set(roles))==4,'expected three distinct peer aliases')
    require(not args.output.exists() and args.output.parent.is_dir(), 'supply a fresh test report path')
    scratch = (args.output.parent.resolve(),args.mac_scratch,args.desktop_scratch,args.laptop_scratch)
    evidence = []
    for network in args.path or NETWORKS:
        with tempfile.TemporaryDirectory(prefix='public-vessel-', dir=scratch[0]) as temp:
            vessel = Vessel(Path(temp), binary)
            peers = []
            try:
                vessel.start()
                for i in range(4):
                    peer = Peer(i,network,roles[i],scratch[i],vessel,assets)
                    peers.append(peer)
                    print(network,NAMES[i],'connected',peer.version,flush=True)
                require(len({p.endpoint for p in peers}) == 4, 'expected four distinct endpoints')
                for source,target in itertools.permutations(range(4),2):
                    start = time.monotonic()
                    measured = flow(vessel,peers,source,target)
                    elapsed = round(1000*(time.monotonic()-start))
                    evidence.append([NAMES[source],NAMES[target],network,peers[source].version,peers[target].version,
                                     *measured,elapsed,args.sha256,server_hash,assets['peer']['hash'],
                                     assets['codex']['hash'],harness,host])
                    print(network,source,'->',target,'4/4',elapsed,'ms',flush=True)
            finally:
                vessel.stop()
                errors=[]
                for peer in peers:
                    try:
                        peer.close()
                    except Exception:
                        errors.append(peer.index)
                require(not errors, 'test peers did not shut down cleanly')
    with args.output.open('x',encoding='utf-8',newline='') as stream:
        out=csv.writer(stream, delimiter='\t',lineterminator='\n')
        out.writerow(['发起端','执行端','路径','发起端 Node','执行端 Node','原生调用','重复去重','断网本机完成',
                      '重连追回','撤权拒读写','撤权阻止排队','耗时 ms','客户端 SHA256','服务端 SHA256',
                      '夹具 SHA256','模拟 CLI SHA256','调度脚本 SHA256','临时客户端脚本 SHA256'])
        out.writerows(evidence)
    print('OK',len(evidence),'flows',4*len(evidence),'states')


if __name__=='__main__':
    os.umask(0o077)
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--vessel',type=Path,required=True)
    parser.add_argument('--package',type=Path,required=True)
    parser.add_argument('--sha256',required=True)
    parser.add_argument('--output',type=Path,required=True)
    parser.add_argument('--path',action='append',choices=NETWORKS)
    for name in ('mac','desktop','laptop'):
        parser.add_argument('--'+name,required=True,help='already authorized SSH alias')
        parser.add_argument('--'+name+'-scratch',required=True,help='temporary directory on the data volume')
    try:
        main(parser.parse_args())
    except Exception as error:
        print('ERROR',str(error)[:126] if isinstance(error,RuntimeError) else type(error).__name__,flush=True)
        raise SystemExit(1)
