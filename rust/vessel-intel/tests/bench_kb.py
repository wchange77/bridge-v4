#!/usr/bin/env python3
"""Run the same release CLI and MCP workload on a fresh synthetic Vessel database."""

import argparse
from contextlib import contextmanager
from functools import lru_cache
from hashlib import sha256
from http.client import HTTPConnection
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
from math import ceil
import os
from pathlib import Path
import random
import re
import select
import socket
import sqlite3
import subprocess
import tempfile
from threading import Thread
from time import perf_counter_ns


DOCUMENTS, SECTIONS, TOPICS, DIMENSIONS = 500, 40, 4_000, 128
SAMPLES = 160
SEED = 0x4b425f32304b
PROJECT = 'kb-fixture'
REPOS = ['fixture-alpha', 'fixture-beta']


def token(index):
    return f'bm_fixture_reader_{index:04x}_release_only'


def dump(path, value):
    path.write_text(json.dumps(value, ensure_ascii=False), encoding='utf-8')


@lru_cache(maxsize=TOPICS)
def vector(topic):
    rng = random.Random(topic ^ SEED)
    return [rng.randrange(-7, 8) / 8 for _ in range(DIMENSIONS)]


class Embeddings(BaseHTTPRequestHandler):
    protocol_version = 'HTTP/1.1'

    def setup(self):
        super().setup()
        self.connection.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)

    def log_message(self, *_):
        pass

    def do_POST(self):
        assert self.path == '/v1/embeddings'
        batch = json.loads(self.rfile.read(int(self.headers['Content-Length'])))['input']
        rows = []
        for index, text in enumerate(batch):
            topic = re.search(r'(?:reference|alias)([0-9a-f]{4})', text)
            assert topic, repr(text)
            rows.append({'index': index, 'embedding': vector(int(topic[1], 16))})
        data = json.dumps({'data': rows}, separators=(',', ':')).encode()
        self.send_response(200)
        self.send_header('Content-Length', str(len(data)))
        self.end_headers()
        self.wfile.write(data)


def markdown(doc):
    lines = []
    for section in range(SECTIONS):
        topic = (doc * SECTIONS + section) % TOPICS
        lines.extend((f'## reference{topic:04x} 容量治理 release plan',
                      f'压力测试与恢复演练 for synthetic service component slot {section}.\n'))
    return '\n'.join(lines)


def fixture(root, repository):
    actions, docs = [], []
    if repository:
        for repo in REPOS:
            (root / repo / 'docs/knowledge').mkdir(parents=True)
    for doc in range(DOCUMENTS):
        folder = root / REPOS[doc // 250] / 'docs/knowledge' if repository else root
        path = folder / f'handbook-{doc:03}.md'
        path.write_text(markdown(doc), encoding='utf-8')
        docs.append(path)
        actions.append({'kind': 'markdown', 'project_id': PROJECT, 'path': path.name, 'from': str(path)})
    if repository:
        # Each independently approved export stays below the per-repository section limit.
        actions = [{'kind': 'repository', 'project_id': PROJECT, 'repo': repo, 'immutable_export': str(root / repo)}
                   for repo in REPOS]
    members = [f'fixture-reader-{i:04}' for i in range(SAMPLES)]
    dump(root / 'acl.json', {
        'projects': {PROJECT: {'public_engineering': True, 'repos': REPOS}},
        'grants': {member: {PROJECT: 'read'} for member in members},
        'tokens': [{'kind': 'member', 'member': member, 'sha256': sha256(token(i).encode()).hexdigest()}
                   for i, member in enumerate(members)],
    })
    return actions, docs[231]


def run_import(binary, db, root, manifest, env):
    start = perf_counter_ns()
    command = [binary, 'import', str(db), str(root / 'acl.json'), str(root / manifest)]
    subprocess.run(command, env=env, check=True, timeout=180)
    return (perf_counter_ns() - start) / 1e6


@contextmanager
def serving(binary, db, root, env):
    process = subprocess.Popen([binary, 'serve', str(db), str(root / 'acl.json'), '127.0.0.1:0'],
                               env=env, stderr=subprocess.PIPE, text=True)
    try:
        assert select.select([process.stderr], [], [], 20)[0], 'server startup timed out'
        line = process.stderr.readline()
        port = re.search(r'127\.0\.0\.1:(\d+)', line)
        assert port, line
        yield int(port[1])
    finally:
        process.terminate()
        try:
            process.wait(6)
        except subprocess.TimeoutExpired:
            process.kill()
            process.wait(4)
        process.stderr.close()


def queries(port, topics, mode):
    latencies, recalled = [], []
    method = 'read_kb_tree' if mode == 'page-tree' else 'search_kb'
    channel = HTTPConnection('127.0.0.1', port, timeout=10)
    try:
        for sample, topic in enumerate(topics):
            semantic = mode == 'hybrid' and sample % 4 == 0
            query = f'alias{topic:04x}' if semantic else f'reference{topic:04x} 容量治理'
            body = json.dumps({'jsonrpc': '2.0', 'id': sample, 'method': 'tools/call', 'params': {
                'name': method, 'arguments': {'project_id': PROJECT, 'query': query, 'limit': 5},
            }})
            headers = {'Authorization': 'Bearer ' + token(sample % SAMPLES),
                       'Content-Type': 'application/json', 'X-Bridge': '1'}
            start = perf_counter_ns()
            channel.request('POST', '/mcp', body=body, headers=headers)
            response = channel.getresponse()
            payload = response.read()
            elapsed = (perf_counter_ns() - start) / 1e6
            assert response.status == 200, (sample, response.status, payload)
            result = json.loads(payload)['result']
            assert not result.get('isError'), (sample, result)
            result = result['structuredContent']
            assert result['mode'] == mode, (sample, result)
            expected = {f'handbook-{i // SECTIONS:03}.md' for i in range(topic, DOCUMENTS * SECTIONS, TOPICS)}
            actual = {Path(hit['path']).name for hit in result['hits']
                      if any(f'reference{topic:04x} ' in title for title in hit['trail'])}
            if sample >= 8:
                latencies.append(elapsed)
                recalled.append(len(actual & expected) / len(expected))
    finally:
        channel.close()
    ordered = sorted(latencies)
    return {'n': len(ordered), **{f'p{p}_ms': round(ordered[ceil(p / 100 * len(ordered)) - 1], 3) for p in (50, 95, 99)},
            'recall_at_5': round(sum(recalled) / len(recalled), 4), 'http_errors': 0}


def prepare(binary, root, env, repository, expect_incremental):
    root.mkdir()
    actions, changed_doc = fixture(root, repository)
    db = root / 'vessel.db'
    dump(root / 'import.json', actions)
    cold = run_import(binary, db, root, 'import.json', env)
    if not repository:
        # The direct Markdown import API changes only one explicitly named document.
        actions = [row for row in actions if row['path'] == changed_doc.name]
    changed_doc.write_text(markdown(231).replace('synthetic service', 'updated fixture', 1), encoding='utf-8')
    dump(root / 'change.json', actions)
    with sqlite3.connect(db) as conn:
        assert conn.execute('SELECT COUNT(*),COUNT(DISTINCT path),COUNT(vector) FROM kb_sections').fetchone() == (20_000, 500, 20_000)
        conn.executescript('''CREATE TABLE fixture_changed(path TEXT);
            CREATE TRIGGER fixture_added AFTER INSERT ON kb_sections BEGIN INSERT INTO fixture_changed VALUES(new.path); END;
            CREATE TRIGGER fixture_deleted AFTER DELETE ON kb_sections BEGIN INSERT INTO fixture_changed VALUES(old.path); END;''')
    delta = run_import(binary, db, root, 'change.json', env)
    with sqlite3.connect(db) as conn:
        changed = conn.execute('SELECT DISTINCT path FROM fixture_changed').fetchall()
        if expect_incremental or not repository:
            assert len(changed) == 1 and Path(changed[0][0]).name == changed_doc.name, changed
        assert conn.execute('SELECT COUNT(*) FROM kb_sections WHERE body LIKE ?', ('%updated fixture%',)).fetchone() == (1,)
    return {'cold_ms': round(cold, 3), 'incremental_ms': round(delta, 3), 'modified_documents': len(changed)}


def bench(args, root):
    base_env = os.environ.copy()
    embedding = ThreadingHTTPServer(('127.0.0.1', 0), Embeddings)
    thread = Thread(target=embedding.serve_forever, daemon=True)
    thread.start()
    env = dict(base_env, VESSEL_BGE_ENDPOINT=f'http://127.0.0.1:{embedding.server_port}/v1/embeddings')
    try:
        versions = [('candidate', args.binary)]
        if args.against:
            versions.insert(0, ('baseline', args.against))
        index = {label: prepare(binary, root / label, env, args.repository, bool(args.against and label == 'candidate'))
                 for label, binary in versions}
        for label, stats in index.items():
            print(json.dumps({'phase': 'index', 'version': label, **stats}), flush=True)
        topics = random.Random(SEED).sample(range(TOPICS), SAMPLES)
        for run in range(1, args.runs + 1):
            for label, binary in (versions if run % 2 else reversed(versions)):
                folder = root / label
                db = folder / 'vessel.db'
                with serving(binary, db, folder, base_env) as port:
                    fts = queries(port, topics, 'fts5')
                    page = queries(port, topics, 'page-tree')
                with serving(binary, db, folder, env) as port:
                    hybrid = queries(port, topics, 'hybrid')
                print(json.dumps({'run': run, 'version': label, 'documents': DOCUMENTS,
                                  'sections': DOCUMENTS * SECTIONS, 'vector_dimensions': DIMENSIONS,
                                  **index[label], 'fts5': fts, 'hybrid': hybrid, 'page-tree': page}), flush=True)
    finally:
        embedding.shutdown()
        embedding.server_close()
        thread.join()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('binary', type=lambda file: Path(file).resolve(strict=True))
    parser.add_argument('--against', type=lambda file: Path(file).resolve(strict=True))
    parser.add_argument('--repository', action='store_true')
    parser.add_argument('--runs', type=int, default=1, help='repeat queries after one cold import and one update')
    args = parser.parse_args()
    if args.runs < 1:
        parser.error('--runs must be positive')
    with tempfile.TemporaryDirectory(prefix='vessel-kb-fixture-') as directory:
        bench(args, Path(directory))


if __name__ == '__main__':
    main()
