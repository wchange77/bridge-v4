#!/usr/bin/env python3
"""Send public news from an external export to the vessel's write-only inbox."""

import argparse
import hashlib
import html
import ipaddress
import json
import os
import re
import stat
import sys
import time
import unicodedata
from datetime import datetime, timezone
from html.parser import HTMLParser
from pathlib import Path
from urllib.error import HTTPError, URLError
from urllib.parse import unquote, urlsplit, urlunsplit
from urllib.request import HTTPRedirectHandler, ProxyHandler, Request, build_opener


class WorkerError(Exception):
    pass


MAX_EXPORT = 2 * 1024 * 1024
SOURCES = ("trendradar", "agents-radar")
PRIVATE = re.compile(
    r"(?:^|[\s(\[=:])(?:[a-z]:[\\/]|~[\\/]|/(?:home|users|root|mnt|volumes|private|tmp|var/log)/|file://)"
    r"|\.env(?:\b|_)|\.ssh\b|id_(?:rsa|ed25519)\b|(?:oauth[_-]?creds|credentials|secrets)\.(?:json|ya?ml)"
    r"|\bbearer\s+\S|\b(?:sk|bm|bvl|brf|gh[pousr]|github_pat)[_-][\w-]{12,}|private key"
    r"|(?:api[_ -]?key|access[_ -]?token|password|authorization|cookie)\s*[=:]"
    r"|■■|台下|安全课题|个人会话|聊天记录|私密日志|个人日志|git-priv"
    r"|(?:private|personal|restricted)[-_ ](?:logs?|repo|transcript|session|conversation)|debug[-_ ]dump", re.I,
)


def decoded_text(value):
    for _ in range(2):
        value = html.unescape(unquote(value))
    return unicodedata.normalize("NFKC", value)


def private(value):
    value = decoded_text(value)
    return bool(PRIVATE.search(value)) or any(unicodedata.category(c) in {"Cc", "Cf", "Cs"} and c not in "\t\r\n" for c in value)


def fingerprinted(value, digests):
    if not digests:
        return False
    value = decoded_text(value).lower()
    for word in re.split(r'[^\w./-]+', value):
        parts = word.split('/')
        candidates = [word, *parts, *(f'{a}/{b}' for a, b in zip(parts, parts[1:]))]
        for candidate in candidates:
            name = candidate.strip('.')
            if name and any(hashlib.sha256(item.encode()).hexdigest() in digests for item in {name, name.removesuffix('.git')}):
                return True
    return False


def private_record(item, digests):
    pending = [item]
    while pending:
        value = pending.pop()
        if isinstance(value, str) and (private(value) or fingerprinted(value, digests)):
            return True
        if isinstance(value, dict):
            pending.extend(value)
            pending.extend(value.values())
        elif isinstance(value, list):
            pending.extend(value)
    return False


class VisibleText(HTMLParser):
    silent = {"script", "style", "template", "noscript"}

    def __init__(self):
        super().__init__(convert_charrefs=True)
        self.blocks = []
        self.chunks = []

    def handle_starttag(self, tag, attrs):
        if tag in self.silent:
            self.blocks.append(tag)
        elif not self.blocks and tag in {"br", "p", "div", "li"}:
            self.chunks.append(" ")

    def handle_startendtag(self, tag, attrs):
        if tag not in self.silent:
            self.handle_starttag(tag, attrs)

    def handle_endtag(self, tag):
        if self.blocks and self.blocks[-1] == tag:
            self.blocks.pop()
        elif not self.blocks and tag in {"p", "div", "li"}:
            self.chunks.append(" ")

    def handle_data(self, data):
        if not self.blocks:
            self.chunks.append(data)


def plain(value, limit, digests):
    if not isinstance(value, str) or len(value) > 20_000:
        raise ValueError
    parser = VisibleText()
    parser.feed(html.unescape(value))
    parser.close()
    clean = " ".join("".join(parser.chunks).replace("<", " ").replace(">", " ").split())
    if private(clean) or fingerprinted(clean, digests):
        raise ValueError
    return clean.encode()[:limit].decode(errors="ignore")


def public_link(value, digests):
    if (not isinstance(value, str) or len(value) > 1000 or private(value) or fingerprinted(value, digests)
            or any(c.isspace() for c in value) or "\\" in value):
        raise ValueError
    parsed = urlsplit(value)
    host = (parsed.hostname or "").encode("idna").decode().lower()
    suffix = host.rpartition(".")[2]
    if (parsed.scheme != "https" or parsed.username is not None or parsed.password is not None
            or parsed.port not in (None, 443) or "." not in host or not re.fullmatch(r"[a-z0-9.-]+", host)
            or suffix in {"", "lan", "local", "localhost", "internal", "test", "home", "onion", "invalid"}
            or re.fullmatch(r"[0-9.]+", host)):
        raise ValueError
    clean = urlunsplit(("https", host, parsed.path or "/", "", ""))
    if len(clean.encode()) > 512:
        raise ValueError
    return clean


def utc_time(raw):
    if isinstance(raw, (int, float)) and not isinstance(raw, bool):
        value = datetime.fromtimestamp(raw, timezone.utc)
    elif isinstance(raw, str) and len(raw) <= 60:
        value = datetime.fromisoformat(raw)
    else:
        raise ValueError
    if value.tzinfo is None or not 2000 <= value.year <= 2099:
        raise ValueError
    return value.astimezone(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")


def records(export):
    if isinstance(export, list):
        return export, None
    if isinstance(export, dict):
        if isinstance(export.get("items"), list):
            return export["items"], export.get("collected_at")
        if isinstance(export.get("standalone_summaries"), list):
            groups = export["standalone_summaries"]
            if len(groups) <= 100:
                return [item for group in groups if isinstance(group, dict)
                        and isinstance(group.get("items"), list) for item in group["items"]], export.get("collected_at")
    raise WorkerError("Unsupported public export format")


def normalize(export, source, digests=frozenset()):
    if source not in SOURCES:
        raise WorkerError("Unknown public source")
    rows, collected_at = records(export)
    if len(rows) > 2000:
        raise WorkerError("Export has more than 2,000 rows")
    safe = {}
    for item in rows:
        if not isinstance(item, dict) or item.get("visibility", "public") != "public" or private_record(item, digests):
            continue
        try:
            title = plain(item.get("title"), 480, digests)
            summary = plain(item.get("summary", item.get("description", "")), 2400, digests)
            url = public_link(item.get("url", item.get("link")), digests)
            published = utc_time(item.get("published_at", item.get("published", item.get("date", collected_at))))
        except (ValueError, OverflowError, OSError, RecursionError):
            continue
        if not title:
            continue
        key = hashlib.sha256(f"{source}:{url}".encode()).hexdigest()
        if key not in safe or published >= safe[key]["published_at"]:
            safe[key] = dict(source=source, id=key, title=title, summary=summary, url=url, published_at=published)
    return sorted(safe.values(), key=lambda item: (item["published_at"], item["id"]), reverse=True)[:100]


class NoRedirect(HTTPRedirectHandler):
    def redirect_request(self, *_args, **_kwargs):
        return None


def deliver(inbox, token, items, attempts=2):
    endpoint = urlsplit(inbox)
    try:
        local = ipaddress.ip_address(endpoint.hostname or "").is_loopback
    except ValueError:
        local = False
    if (endpoint.scheme != "https" and not (endpoint.scheme == "http" and local)) or not endpoint.hostname or endpoint.username is not None or endpoint.password is not None or endpoint.query or endpoint.fragment or not endpoint.path.endswith("/v1/radar/inbox"):
        raise WorkerError("Inbox must be HTTPS or a loopback fixture")
    if not re.fullmatch(r"brf_[a-zA-Z0-9][a-zA-Z0-9_.-]{31,79}", token):
        raise WorkerError("Missing or invalid feeder credential")
    if not items:
        raise WorkerError("Export contains no acceptable items")
    opener = build_opener(ProxyHandler({}), NoRedirect())
    for offset in range(0, len(items), 20):
        data = json.dumps({"items": items[offset:offset + 20]}, ensure_ascii=False).encode()
        request = Request(inbox, data, {"Content-Type": "application/json", "X-Bridge": "1", "Authorization": f"Bearer {token}"}, method="POST")
        for attempt in range(attempts):
            try:
                with opener.open(request, timeout=8) as response:
                    if response.status != 202:
                        raise WorkerError("Inbox did not accept the batch")
                break
            except HTTPError as err:
                code = err.code
                err.close()
                if not (code == 429 or 500 <= code < 600) or attempt + 1 == attempts:
                    raise WorkerError(f"Inbox rejected delivery ({code})") from None
            except (URLError, TimeoutError, OSError):
                if attempt + 1 == attempts:
                    raise WorkerError("Inbox unavailable") from None
            time.sleep(attempt + 1)


def unique_fields(pairs):
    fields = dict(pairs)
    if len(fields) != len(pairs):
        raise WorkerError("Invalid JSON with duplicate fields")
    return fields


def load_export(path):
    if not isinstance(path, Path) or not path.name.endswith(".json") or private(path.name):
        raise WorkerError("Expected a public JSON export file")
    flags = os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK
    with os.fdopen(os.open(path, flags), "rb") as stream:
        status = os.fstat(stream.fileno())
        if not stat.S_ISREG(status.st_mode) or status.st_size > MAX_EXPORT:
            raise WorkerError("Invalid public export file")
        data = stream.read(MAX_EXPORT + 1)
    if len(data) > MAX_EXPORT:
        raise WorkerError("Public export exceeds 2 MiB")
    return json.loads(data, object_pairs_hook=unique_fields)


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--export", required=True, type=Path)
    parser.add_argument("--inbox", required=True)
    parser.add_argument("--source", default="trendradar", choices=SOURCES)
    parser.add_argument('--private-fingerprints', type=Path, help='approved JSON array of lowercase SHA-256 digests')
    args = parser.parse_args(argv)
    try:
        digests = load_export(args.private_fingerprints) if args.private_fingerprints else []
        if not isinstance(digests, list) or len(digests) > 4096 or not all(isinstance(digest, str) and re.fullmatch(r'[0-9a-f]{64}', digest) for digest in digests):
            raise WorkerError('Invalid private fingerprint list format')
        accepted = normalize(load_export(args.export), args.source, frozenset(digests))
        deliver(args.inbox, os.environ.get("VESSEL_RADAR_TOKEN", ""), accepted)
    except WorkerError as error:
        print(f"radar feeder: {error}", file=sys.stderr)
        return 1
    except (ValueError, OSError, RecursionError):
        print("radar feeder: invalid export or inbox configuration", file=sys.stderr)
        return 1
    print(json.dumps({"source": args.source, "accepted": len(accepted)}))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
