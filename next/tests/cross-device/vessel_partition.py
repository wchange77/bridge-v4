"""Cut just one receiver's temporary test path, leaving its sender and the service online."""
import argparse
from collections import deque
from contextlib import ExitStack
import csv
import http.client
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import secrets
import sys
import tempfile
import threading
import time
from types import SimpleNamespace

from task_matrix import (NAMES, NETWORKS, Peer, Vessel, private_write, require, route,
                         sha, verify_files)

ENDPOINT = '/api/vessel/runs'


class Gate:
    """Only forward a synthetic binding to this run's loopback service."""
    def __init__(self, vessel, index):
        self.vessel = vessel
        self.index = index
        self.cut = threading.Event()
        self.dropped = 0
        self.last_pulse = None
        self.recent = deque(maxlen=5)
        self.secret = 'Bearer bvl_' + vessel.keys[index]
        gate = self

        class Handler(BaseHTTPRequestHandler):
            def setup(self):
                super().setup()
                self.connection.settimeout(5)

            def log_message(self, *_):
                pass

            def do_POST(self):
                size = self.headers.get('Content-Length','')
                if (self.path != ENDPOINT or not size.isdecimal() or not 0 < int(size) <= 32768
                        or self.headers.get_all('Authorization') != [gate.secret]
                        or self.headers.get_all('X-Bridge') != ['1']
                        or self.headers.get_all('Content-Type') != ['application/json']):
                    self.send_error(403)
                    return
                data = self.rfile.read(int(size))
                if gate.cut.is_set():
                    gate.dropped += 1
                    self.close_connection = True
                    return
                status, response = gate.call(data)
                if status == 200 and json.loads(data).get('action',{}).get('op') == 'pulse':
                    gate.last_pulse = time.monotonic()
                self.send_response(status)
                self.send_header('Content-Type','application/json')
                self.send_header('Content-Length',str(len(response)))
                self.send_header('Cache-Control','no-store')
                self.end_headers()
                self.wfile.write(response)

        self.http = ThreadingHTTPServer(('127.0.0.1',0), Handler)
        self.thread = threading.Thread(target=self.http.serve_forever,daemon=True)
        self.thread.start()
        self.binding = SimpleNamespace(keys=vessel.keys,port=self.http.server_port)

    def call(self, data):
        # A receiver can legitimately lose an acknowledgement. Keep a short
        # trace of fixed verbs/statuses only. Never serialize a request or reply.
        payload = json.loads(data)
        verb = payload.get('action', {}).get('op', payload.get('op'))
        if verb not in ('list','get','pulse','submit','claim','start','finish','stop'):
            verb = 'other'
        started = time.monotonic()
        status = 0
        conn = http.client.HTTPConnection('127.0.0.1',self.vessel.port,timeout=5)
        try:
            conn.request('POST',ENDPOINT,body=data,headers={'Authorization':self.secret,
                         'X-Bridge':'1','Content-Type':'application/json'})
            resp = conn.getresponse()
            body = resp.read(65536)
            status = resp.status
            return status, body
        finally:
            self.recent.append((verb, status, round((time.monotonic()-started)*1000)))
            conn.close()

    def online(self):
        require(not self.cut.is_set(), 'sender disconnected')
        status, data = self.call(b'{"op":"list"}')
        require(status == 200, 'control device unavailable')
        entries = json.loads(data)['data']
        require(len(entries['routes']) == 1 and entries['ttl'] == 45, 'unexpected control route')
        info = entries['routes'][0]
        require(info['side'] == 'sender', 'wrong control device')
        return info

    def close(self):
        self.http.shutdown()
        self.http.server_close()
        self.thread.join(timeout=3)
        require(not self.thread.is_alive(), 'fixture did not close')

def pairs():
    # Two independent sender/receiver pairs stay authorized in each round.
    for (a,b),(c,d) in [((0,1),(2,3)),((0,2),(1,3)),((0,3),(1,2))]:
        yield ((a,b),(c,d))
        yield ((b,a),(d,c))


def exercise(vessel, peers, gates, group):
    vessel.generation += 1
    private_write(vessel.root/'vessel-runs.json',dict(schema='crush.run-policy/1',
                  generation=vessel.generation,routes=[
                      dict(member='alice',route=route(*pair)) for pair in group]))
    pending = {}
    for origin,target in group:
        def send(op, key=None):
            return peers[origin].call(op,target,key)
        def receive(op, key=None):
            return peers[target].call(op,origin,key)
        require(receive('accept')['ready'], 'worker offline')
        first = send('submit')
        require(receive('run')['turns'] == 1 and send('done',first['id'])['done'], 'control run failed')
        second = send('hold')
        require(receive('started')['started'] and send('running')['running'], 'held work not started')
        entry = gates[origin].online()
        require(entry['online'] and entry['route'] == route(origin,target), 'missing live receiver')
        gate = gates[target]
        gate.cut.set()
        before = gate.dropped
        saved = receive('finish-offline',second['id'])
        require(saved['local'] == 1 and saved['delivered'] == 0 and gate.dropped > before,
                'did not isolate completion from vessel')
        require(send('running')['running'] and gates[origin].online()['online'], 'sender lost its control channel')
        pending[origin] = (second['id'],entry['offer'],gate.last_pulse)

    # Keep checking the unaffected senders until the real 45-second leases
    # expire. No clock adjustment, device restart or production outage.
    while True:
        remaining = max(stamp+45.2-time.monotonic() for _,_,stamp in pending.values())
        if remaining <= 0:
            break
        for origin,target in group:
            require(peers[origin].call('running',target)['running'], 'unaffected sender went offline')
        time.sleep(min(6,remaining))

    observations = []
    for origin,target in group:
        key,offer,stamp = pending[origin]
        live = gates[origin].online()
        require(not live['online'] and live['offer'] is None, 'stale receiver still available')
        elapsed = round(1000*(time.monotonic()-stamp))
        denied = dict(op='run',route=route(origin,target),
                      action=dict(op='submit',id=secrets.token_hex(16),text='must be refused',offer=offer))
        status,_ = gates[origin].call(json.dumps(denied).encode())
        require(status == 403, 'stale offer was accepted')
        gates[target].cut.clear()
        require(peers[target].call('resume',origin)['recovered'] == 1, 'missing local recovery')
        result = peers[origin].call('receipt',target,key)
        require(result['queried'] == result['duplicate'] == 1, 'recovered id was not deduplicated')
        require(gates[origin].online()['online'], 'heartbeat not restored')
        require(peers[origin].call('queue',target)['queued'], 'queue step failed')
        observations.append([NAMES[origin],NAMES[target],elapsed,status,result['queried'],result['duplicate']])
    vessel.authorize()
    for origin,target in group:
        require(peers[origin].call('denied',target)['blocked'] == 2, 'revocation failed')
        stop = peers[target].call('revoked',origin)
        require(stop['turns'] == 2 and stop['undispatched'] == 1, 'extra dispatch')
    return observations


def run(args):
    require(sys.platform == 'linux' and not args.output.exists(), 'use a new path on the Ubuntu test host')
    binary, service, assets = verify_files(args)
    roles = (None,args.mac,args.desktop,args.laptop)
    require(len(set(roles)) == 4, 'use distinct peers')
    scratch = (args.output.parent.resolve(),args.mac_scratch,args.desktop_scratch,args.laptop_scratch)
    # Each network gets a new vessel, gate set and peer processes. A long
    # run can therefore be repeated per path without reusing partial leases.
    networks = (args.path,) if args.path else NETWORKS
    rows = []
    for network in networks:
        with ExitStack() as stack:
            folder = stack.enter_context(tempfile.TemporaryDirectory(dir=scratch[0],prefix='test-link-'))
            vessel = Vessel(Path(folder),binary)
            stack.callback(vessel.stop)
            vessel.start()
            peers, gates = [], []
            for i in range(4):
                gate = Gate(vessel,i)
                stack.callback(gate.close)
                client = Peer(i,network,roles[i],scratch[i],gate.binding,assets)
                stack.callback(client.close)
                peers.append(client)
                gates.append(gate)
            require(len({p.endpoint for p in peers}) == 4, 'duplicate host binding')
            for index,group in enumerate(pairs(),1):
                try:
                    observed = exercise(vessel,peers,gates,group)
                except Exception:
                    for gate in gates:
                        trace = ' '.join(f'{verb}/{status}/{ms}ms' for verb,status,ms in tuple(gate.recent))
                        print('TRACE', NAMES[gate.index], trace, flush=True)
                    raise
                rows.extend([*r,network,args.sha256,service,sha(Path(__file__).read_bytes())] for r in observed)
                print(network,index,'/ 6',*[r[2] for r in observed],flush=True)
    expected = {(a,b,n) for n in networks for a in NAMES for b in NAMES if a != b}
    require(len(rows) == len(expected) and {(r[0],r[1],r[6]) for r in rows} == expected, 'missing test paths')
    with args.output.open('x',encoding='utf8',newline='') as stream:
        out = csv.writer(stream,delimiter='\t',lineterminator='\n')
        out.writerow(['发起端','执行端','心跳过期复核 ms','离线提交拒绝码','原编号追回','重投去重','路径',
                      '客户端 SHA256','服务端 SHA256','断线脚本 SHA256'])
        out.writerows(rows)
    print(f'OK {len(rows)} isolated receiver faults')


if __name__ == '__main__':
    os.umask(0o077)
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--vessel',type=Path,required=True)
    parser.add_argument('--package',type=Path,required=True)
    parser.add_argument('--sha256',required=True)
    parser.add_argument('--output',type=Path,required=True)
    parser.add_argument('--path',choices=NETWORKS,
                        help='Run one whole network. Final validation still requires both networks.')
    for device in ('mac','desktop','laptop'):
        parser.add_argument('--'+device,required=True)
        parser.add_argument('--'+device+'-scratch',required=True)
    try:
        run(parser.parse_args())
    except Exception as exc:
        print('ERROR',str(exc)[:120] if isinstance(exc,RuntimeError) else type(exc).__name__,flush=True)
        raise SystemExit(1)
