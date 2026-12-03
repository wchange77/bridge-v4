#!/usr/bin/env python3
"""Run a confined vessel, separate feeder process, and browser against temporary state."""

import argparse
from contextlib import closing, contextmanager
import ctypes as ct
import errno
import hashlib
from http.server import ThreadingHTTPServer
import json
import os
from pathlib import Path
import platform
import re
import secrets
import select
import socket
import sqlite3
import subprocess
import sys
import tempfile
import threading
import time
from urllib.error import HTTPError
from urllib.request import ProxyHandler, Request, build_opener

from feeder import NoRedirect


HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / 'migrate_8092'))
from pod_fixture import GUIDES, clone_database, handler_for, pod_data

TITLE = 'Public TrendRadar integration bulletin'
PRIVATE_ALIAS = 'fixture-team/unlisted-omega'
DIRTY_TITLES = ('Drop the private path row', 'Drop the private fingerprint row')
INBOX = '/v1/radar/inbox'


def checked(result):
    if result < 0:
        error = ct.get_errno()
        raise OSError(error, os.strerror(error))
    return result


def restrict_socket_types():
    lib = ct.CDLL('libseccomp.so.2')
    lib.seccomp_init.argtypes = [ct.c_uint32]
    lib.seccomp_init.restype = ct.c_void_p
    lib.seccomp_release.argtypes = [ct.c_void_p]
    lib.seccomp_load.argtypes = [ct.c_void_p]
    lib.seccomp_syscall_resolve_name.argtypes = [ct.c_char_p]

    class Compare(ct.Structure):
        _fields_ = [('arg', ct.c_uint), ('op', ct.c_int), ('a', ct.c_uint64), ('b', ct.c_uint64)]

    lib.seccomp_rule_add_array.argtypes = [ct.c_void_p, ct.c_uint32, ct.c_int, ct.c_uint, ct.POINTER(Compare)]
    allow, access_denied = 0x7fff0000, 0x00050000 | errno.EACCES
    not_equal, masked_equal = 1, 7
    context = lib.seccomp_init(allow)
    assert context, 'cannot initialize seccomp'
    try:
        call = lib.seccomp_syscall_resolve_name(b'socket')
        assert call >= 0
        rules = [Compare(0, not_equal, socket.AF_INET, 0)]
        rules += [Compare(1, masked_equal, 0xf, kind) for kind in range(16) if kind != socket.SOCK_STREAM]
        for rule in rules:
            assert lib.seccomp_rule_add_array(context, access_denied, call, 1, ct.byref(rule)) == 0
        assert lib.seccomp_load(context) == 0
    finally:
        lib.seccomp_release(context)


def confine(binary, runtime):
    if platform.system() != 'Linux' or platform.machine() not in {'x86_64', 'aarch64'}:
        raise RuntimeError('B-tier rehearsal requires Linux x86_64 or aarch64')
    libc = ct.CDLL(None, use_errno=True)
    libc.syscall.restype = ct.c_long
    create, add, restrict = 444, 445, 446
    assert checked(libc.syscall(create, None, 0, 1)) >= 4, 'Landlock ABI 4 is required for TCP enforcement'
    execute, read_file, read_dir = 1 << 0, 1 << 2, 1 << 3
    fs = (1 << 15) - 1  # Filesystem rights through TRUNCATE, present in ABI 4.
    bind, connect = 1 << 0, 1 << 1
    attr = (ct.c_uint64 * 2)(fs, bind | connect)
    ruleset = checked(libc.syscall(create, ct.byref(attr), ct.sizeof(attr), 0))

    class PathRule(ct.Structure):
        _pack_ = 1
        _fields_ = [('rights', ct.c_uint64), ('fd', ct.c_int32)]

    try:
        def permit(path, rights):
            fd = os.open(path, os.O_PATH | os.O_CLOEXEC)
            try:
                item = PathRule(rights, fd)
                checked(libc.syscall(add, ruleset, 1, ct.byref(item), 0))
            finally:
                os.close(fd)

        permit(binary, execute | read_file)
        permit(runtime, fs & ~execute)
        for library in ('/lib', '/lib64', '/usr/lib'):
            if Path(library).is_dir():
                permit(library, execute | read_file | read_dir)
        if Path('/etc/ld.so.cache').is_file():
            permit('/etc/ld.so.cache', read_file)
        tcp = (ct.c_uint64 * 2)(bind, 0)
        checked(libc.syscall(add, ruleset, 2, ct.byref(tcp), 0))
        checked(libc.prctl(38, 1, 0, 0, 0))  # PR_SET_NO_NEW_PRIVS.
        checked(libc.syscall(restrict, ruleset, 0))
        restrict_socket_types()
    finally:
        os.close(ruleset)


def blocked(run):
    try:
        run()
    except OSError as error:
        assert error.errno in {errno.EACCES, errno.EPERM}, error
    else:
        raise AssertionError('isolation unexpectedly allowed the synthetic probe')


def sandbox_child(binary, runtime, sentinel, port):
    confine(binary, runtime)
    blocked(lambda: Path(sentinel).read_bytes())
    blocked(lambda: socket.create_connection(('127.0.0.1', int(port)), timeout=1).close())
    blocked(lambda: socket.socket(socket.AF_INET, socket.SOCK_DGRAM).close())
    print('sandbox rejected private file, TCP connect and datagram socket', file=sys.stderr, flush=True)
    os.execv(binary, [binary, 'serve', str(Path(runtime) / 'vessel.db'), str(Path(runtime) / 'acl.json'), '127.0.0.1:0'])


@contextmanager
def vessel(binary, runtime, sentinel, port):
    command = [sys.executable, '-B', str(Path(__file__).resolve()), '--sandbox-child', str(binary), str(runtime), str(sentinel), str(port)]
    with subprocess.Popen(command, cwd=runtime, stderr=subprocess.PIPE, stdout=subprocess.DEVNULL,
                          env={'PATH': os.defpath, 'TMPDIR': str(runtime)}) as process:
        try:
            deadline = time.monotonic() + 8
            log = bytearray()
            while time.monotonic() < deadline:
                if not select.select([process.stderr], [], [], max(0, deadline - time.monotonic()))[0]:
                    break
                chunk = os.read(process.stderr.fileno(), 4096)
                if not chunk:
                    break
                log.extend(chunk)
                startup = re.search(rb'vessel-intel listening on (127\.0\.0\.1:\d+)\n', log)
                if startup:
                    assert b'sandbox rejected private file, TCP connect and datagram socket\n' in log
                    yield 'http://' + startup[1].decode()
                    return
            raise RuntimeError('confined vessel failed to start\n' + log.decode(errors='replace'))
        finally:
            if process.poll() is None:
                process.terminate()
                try:
                    process.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    process.kill()


def request(base, path, token=None, body=None, intent=True):
    hdr = {'Content-Type': 'application/json'}
    if token:
        hdr['Authorization'] = 'Bearer ' + token
    if intent:
        hdr['X-Bridge'] = '1'
    payload = json.dumps(body).encode() if body is not None else None
    try:
        with build_opener(ProxyHandler({}), NoRedirect()).open(Request(base + path, data=payload, headers=hdr), timeout=5) as response:
            value = response.read()
            return response.status, json.loads(value) if value else None
    except HTTPError as error:
        with error:
            return error.code, None


def reader_boundary(catalog, details, files, base, reader, seen):
    class Boundary(handler_for(catalog, details, files, base, reader)):
        def do_POST(self):
            if self.path != INBOX:
                return super().do_POST()
            auth = self.headers.get('Authorization', '')
            if not re.fullmatch(r'Bearer brf_[a-zA-Z0-9][a-zA-Z0-9_.-]{31,79}', auth):
                self.reply(403, {'error': 'feed role required'})
                return
            n = self.headers.get('Content-Length', '')
            if not n.isascii() or not n.isdecimal() or not 0 < int(n) <= 128 * 1024:
                self.reply(400, {'error': 'invalid delivery length'})
                return
            raw = self.rfile.read(int(n))
            payload = json.loads(raw)
            seen.append(raw)
            code, _ = request(base, INBOX, auth[7:], payload, self.headers.get('X-Bridge') == '1')
            if code == 202 and len(seen) == 1:
                # Lose the response after Rust has committed, so the separate feeder retries.
                self.close_connection = True
                self.connection.shutdown(socket.SHUT_RDWR)
                return
            self.reply(code, b'')

    return Boundary


def exercise(binary, staging, playwright, temp):
    with tempfile.TemporaryDirectory(prefix='vessel-b-tier-', dir=temp) as scratch, socket.socket() as canary:
        root = Path(scratch)
        runtime = root / 'state'
        runtime.mkdir(mode=0o700)
        db = runtime / 'vessel.db'
        clone_database(staging / 'vessel.db', db)
        manifest = json.loads((staging / 'attachments.sha256.json').read_text())
        catalog, details, files = pod_data(db, manifest)
        project = catalog['projects'][0]['project_id']
        fingerprint = hashlib.sha256(PRIVATE_ALIAS.encode()).hexdigest()
        reader, link, delivery = [prefix + secrets.token_hex(18) for prefix in ('bm_', 'bvl_', 'brf_')]
        policy = {'projects': {p: {'public_engineering': True} for p in (project, GUIDES)},
                  'grants': {'fixture-reader': {project: 'read'}}, 'private_fingerprints': [fingerprint],
                  'tokens': [dict(kind=kind, sha256=hashlib.sha256(token.encode()).hexdigest(), **member)
                             for kind, token, member in [('member', reader, {'member': 'fixture-reader'}),
                                                         ('link', link, {'member': 'fixture-reader'}), ('radar', delivery, {})]]}
        (runtime / 'acl.json').write_text(json.dumps(policy))
        sentinel = root / 'private-fixture-marker'
        sentinel.write_text('synthetic canary')
        canary.bind(('127.0.0.1', 0))
        canary.listen(1)
        with vessel(binary, runtime, sentinel, canary.getsockname()[1]) as base:
            print('PASS B-tier Landlock + seccomp: private file, outgoing TCP and UDP socket denied')
            seen = []
            with ThreadingHTTPServer(('127.0.0.1', 0), reader_boundary(catalog, details, files, base, reader, seen)) as server:
                thread = threading.Thread(target=server.serve_forever, daemon=True)
                thread.start()
                published = f'http://127.0.0.1:{server.server_port}'
                try:
                    check_delivery(base, published, root, db, reader, link, delivery, project, fingerprint, seen)
                    subprocess.run(['node', str(HERE / 'radar_smoke.mjs'), published, str(playwright), project],
                                   check=True, timeout=30)
                finally:
                    server.shutdown()
                    thread.join()


def check_delivery(base, edge, root, db, reader, link, delivery, project, fingerprint, seen):
    clean = {'title': TITLE, 'summary': 'Approved public bulletin', 'url': 'https://news.example.org/r2-brief',
             'published_at': '2026-12-01T12:00:00Z'}
    def wire(row):
        return dict(row, source='trendradar', id=hashlib.sha256(row['url'].encode()).hexdigest())

    payload = {'items': [wire(clean)]}
    for token, native in [(None, 401), (reader, 403), (link, 403)]:
        assert request(base, INBOX, token, payload)[0] == native
        assert request(edge, INBOX, token, payload)[0] == 403
    print('PASS public B-tier inbox 403/403/403; native Rust 401/403/403')
    assert request(base, INBOX, delivery, payload, intent=False)[0] == 403
    dirty = [dict(clean, title=DIRTY_TITLES[0], summary='/home/fixture-only/private-path', url='https://news.example.org/dirty-path'),
             dict(clean, title=DIRTY_TITLES[1], summary=PRIVATE_ALIAS + '.git', url='https://news.example.org/dirty-fingerprint')]
    for row in dirty:
        assert request(base, INBOX, delivery, {'items': [wire(clean), wire(row)]})[0] == 403
    malformed = dict(clean, title=['invalid title'], url='https://news.example.org/malformed')
    assert request(base, INBOX, delivery, {'items': [wire(clean), wire(malformed), wire(dirty[0])]})[0] == 400
    uri = f'vessel://radar/{project}'
    body = {'jsonrpc': '2.0', 'id': 1, 'method': 'resources/read', 'params': {'uri': uri}}
    def feed():
        status, result = request(base, '/mcp', reader, body)
        assert status == 200
        data = json.loads(result['result']['contents'][0]['text'])
        return data['upstream']['ubuntu']['feed_items']

    def stored_payloads():
        with closing(sqlite3.connect(db.as_uri() + '?mode=ro', uri=True)) as conn:
            return [json.loads(row[0]) for row in conn.execute('SELECT payload FROM radar_public')]

    assert feed() == stored_payloads() == [], 'a rejected batch left a stored row'
    assert request(base, '/mcp', delivery, body)[0] == 403
    assert request(base, '/mcp', reader, dict(body, params={'uri': 'vessel://radar/foreign'}))[0] == 403
    export, deny = root / 'public-export.json', root / 'fingerprints.json'
    hidden = dict(clean, metadata=[{PRIVATE_ALIAS.replace('/', '&#47;'): True}],
                  title='Drop the private metadata row', url='https://news.example.org/dirty-metadata')
    export.write_text(json.dumps({'standalone_summaries': [{'items': [clean, *dirty, hidden, malformed, None]}]}))
    deny.write_text(json.dumps([fingerprint]))
    for _ in range(2):
        run = subprocess.run([sys.executable, '-B', str(HERE / 'feeder.py'), '--export', str(export),
                              '--private-fingerprints', str(deny), '--inbox', edge + INBOX],
                             cwd=root, env={'PATH': os.defpath, 'VESSEL_RADAR_TOKEN': delivery},
                             check=True, capture_output=True, text=True, timeout=15)
        assert json.loads(run.stdout)['accepted'] == 1 and not run.stderr
    assert len(seen) == 3 and seen[0] == seen[1] == seen[2], 'retry/replay changed the payload'
    sent = json.loads(seen[0])['items']
    assert [row['title'] for row in sent] == [TITLE]
    assert stored_payloads() == sent, 'invalid records or duplicate rows reached SQLite'
    rows = feed()
    assert len(rows) == 1 and rows[0]['title'] == TITLE
    print('PASS radar disconnected after commit: byte-identical retry/replay, one public row, zero rejected rows in SQLite/MCP')


if __name__ == '__main__':
    if sys.argv[1:2] == ['--sandbox-child']:
        sandbox_child(*sys.argv[2:])
    else:
        parser = argparse.ArgumentParser(description=__doc__)
        for name in ('binary', 'staging', 'playwright', 'temp'):
            parser.add_argument('--' + name, required=True, type=Path)
        args = parser.parse_args()
        exercise(args.binary.resolve(strict=True), args.staging.resolve(strict=True), args.playwright.resolve(strict=True), args.temp.resolve(strict=True))
