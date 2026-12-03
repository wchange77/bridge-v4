import hashlib
import json
import os
import subprocess
import sys
import tempfile
import threading
import unittest
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from unittest.mock import patch
from urllib.error import URLError

import feeder


GOOD = {"title": "<b>Release &amp; docs</b><script>drop this</script>", "summary": "<style>drop</style>Notes",
        "url": "https://news.example.org/release?ref=rss", "published_at": "2026-12-01T20:15:00+08:00"}
TOKEN = "brf_" + "directory_fixture_not_secret_001"


class FeederTest(unittest.TestCase):
    def test_public_allowlist_html_time_and_deduplication(self):
        clean = feeder.normalize({"items": [GOOD, GOOD, {**GOOD, "visibility": "private"}]}, "trendradar")
        self.assertEqual(len(clean), 1)
        self.assertEqual(set(clean[0]), {"source", "id", "title", "summary", "url", "published_at"})
        self.assertEqual(clean[0]["title"], "Release & docs")
        self.assertEqual(clean[0]["summary"], "Notes")
        self.assertEqual(clean[0]["published_at"], "2026-12-01T12:15:00Z")
        self.assertEqual(clean[0]["url"], "https://news.example.org/release")

    def test_private_paths_credentials_and_inner_links_fail_closed(self):
        for item in [
            {**GOOD, "title": "&#47;home/fixture/file"},
            {**GOOD, "summary": "Authorization: Bearer fixture"},
            {**GOOD, "url": "https://127.0.0.1/private"},
            {**GOOD, "url": "https://host.internal/stories"},
            {**GOOD, "url": "https://person@news.example.org/stories"},
            {**GOOD, "published_at": "2026-02-31T12:00:00Z"},
        ]:
            self.assertEqual(feeder.normalize([item], "trendradar"), [])

    def test_notification_standalone_export_and_unrecognized_shape(self):
        data = {"standalone_summaries": [{"items": [{**GOOD, "summary": "Works"}]}]}
        self.assertEqual(feeder.normalize(data, "trendradar")[0]["summary"], "Works")
        with self.assertRaises(feeder.WorkerError):
            feeder.normalize({"private_conversations": [GOOD]}, "trendradar")

    def test_fingerprints_drop_entire_entry_before_truncation(self):
        digest = hashlib.sha256(b'research-fixture/omega').hexdigest()
        rows = [GOOD,
                {**GOOD, 'url':'https://news.example.org/research-fixture/omega.git', 'title':'Omit the URL row'},
                {**GOOD, 'url':'https://news.example.org/hidden', 'summary':'early text ' * 250 + ' Research-Fixture/%6Fmega.git'},
                {**GOOD, 'url':'https://news.example.org/wrong-origin', 'title':'Public text, disallowed source',
                 'metadata': {'origin': 'Research-Fixture/Omega'}}]
        clean = feeder.normalize(rows, 'trendradar', {digest})
        self.assertEqual([row['title'] for row in clean], ['Release & docs'])

    def test_malformed_and_nested_private_metadata_never_reach_the_inbox(self):
        alias = 'research-fixture/omega'
        digest = hashlib.sha256(alias.encode()).hexdigest()
        rows = [
            GOOD, None, {**GOOD, 'title': ['invalid']}, {**GOOD, 'published_at': 'invalid'},
            {**GOOD, 'url': 'https://news.example.org/private-metadata',
             'metadata': [{'hint': '&#47;home/fixture-only/private-path'}]},
            {**GOOD, 'url': 'https://news.example.org/private-field', 'metadata': {alias: True}},
            {**GOOD, 'url': 'https://news.example.org/private-encoded-field',
             'metadata': {'research-fixture&#47;%6Fmega': 'ignored value'}},
            {**GOOD, 'url': 'https://news.example.org/malformed-unicode', 'metadata': '\ud800'},
        ]
        self.assertEqual(feeder.normalize(rows, 'trendradar', {digest}),
                         feeder.normalize([GOOD], 'trendradar'))

    def test_ambiguous_json_keys_are_rejected_before_delivery(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / 'ambiguous.json'
            path.write_text('[{"title":"private fixture","title":"apparently public"}]')
            with self.assertRaises(feeder.WorkerError):
                feeder.load_export(path)

    def test_offline_retry_is_bounded_and_keeps_the_same_first_batch(self):
        items = feeder.normalize([GOOD], 'trendradar') * 21
        with patch.object(feeder, 'build_opener') as opener, patch.object(feeder.time, 'sleep') as delay:
            send = opener.return_value.open
            send.side_effect = URLError('fixture offline')
            with self.assertRaisesRegex(feeder.WorkerError, '^Inbox unavailable$'):
                feeder.deliver('http://127.0.0.1:1/v1/radar/inbox', TOKEN, items)
        self.assertEqual(send.call_count, 2)
        delay.assert_called_once_with(1)
        first, second = [call.args[0].data for call in send.call_args_list]
        self.assertEqual(second, first)
        self.assertEqual(json.loads(first)['items'], items[:20])

    def test_cli_delivers_once_and_never_follows_redirects(self):
        records = []

        class Sink(BaseHTTPRequestHandler):
            def log_message(self, *_args):
                pass

            def do_POST(self):
                records.append((self.path, self.headers.get("X-Bridge"), self.headers.get("Authorization"),
                                json.loads(self.rfile.read(int(self.headers["Content-Length"])))))
                self.send_response(307 if self.path == "/redirect/v1/radar/inbox" else 202)
                if self.path.startswith("/redirect"):
                    self.send_header("Location", "/stolen/v1/radar/inbox")
                self.end_headers()

        with ThreadingHTTPServer(("127.0.0.1", 0), Sink) as sink, tempfile.TemporaryDirectory() as tmp:
            thread = threading.Thread(target=sink.serve_forever, daemon=True)
            thread.start()
            path = Path(tmp) / "brief.json"
            path.write_text(json.dumps([GOOD]), encoding="utf-8")
            try:
                for prefix, code in [("", 0), ("/redirect", 1)]:
                    result = subprocess.run([sys.executable, feeder.__file__, "--export", str(path), "--inbox",
                                             f"http://127.0.0.1:{sink.server_port}{prefix}/v1/radar/inbox"],
                                            env={**os.environ, "VESSEL_RADAR_TOKEN": TOKEN}, capture_output=True, text=True, timeout=10)
                    self.assertEqual(result.returncode, code, result.stderr)
                    self.assertNotIn(TOKEN, result.stdout + result.stderr)
            finally:
                sink.shutdown()
        self.assertEqual([r[0] for r in records], ["/v1/radar/inbox", "/redirect/v1/radar/inbox"])
        self.assertEqual(records[0][1:3], ("1", "Bearer " + TOKEN))
        self.assertEqual(records[0][3]["items"][0]["title"], "Release & docs")


if __name__ == "__main__":
    unittest.main()
