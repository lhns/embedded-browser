#!/usr/bin/env python3
"""Serves the JS corpus (testpages/js) to the firmware in QEMU over real sockets.

One TCP port per item; each replays the item's fixtures.json exactly as
crates/embedded-browser-js/src/replay.rs does, but over HTTP, WebSocket (RFC 6455) and
Server-Sent Events. The items and ports are in testpages/js/qemu-corpus.txt, which the firmware
(boards/shared-qemu/corpus.rs) reads too.

  qemu-corpus-server.py [testpages-dir]     default: testpages next to scripts/

A request is answered by, in order: `/` -> the item's index.html; a file in the item's
directory; a file under testpages/ (so `../../fetched/tasmota/root.js` from `/` finds
testpages/fetched/tasmota/root.js); the fixture rows. Stdlib only. Logs one line per request.
"""
import base64
import hashlib
import http.server
import json
import os
import re
import select
import socketserver
import struct
import sys
import threading
import time
from urllib.parse import unquote, urlsplit

MANIFEST = "qemu-corpus.txt"  # under testpages/js
GUID = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11"
TYPES = {
    ".html": "text/html",
    ".js": "text/javascript",
    ".css": "text/css",
    ".json": "application/json",
    ".svg": "image/svg+xml",
    ".png": "image/png",
}
LOG = threading.Lock()


def read_items(root):
    """The manifest's (item directory under testpages/js, port) rows."""
    items = []
    with open(os.path.join(root, "js", MANIFEST), encoding="utf-8") as f:
        for line in f:
            fields = line.split("#")[0].split()
            if fields:
                items.append((fields[0], int(fields[1])))
    return items


def log(port, text):
    with LOG:
        print(f"{port} {text}", flush=True)


class Fixtures:
    def __init__(self, path):
        with open(path, encoding="utf-8") as f:
            data = json.load(f)
        self.http = data.get("http", [])
        self.ws = data.get("ws", [])
        self.sse = data.get("sse", [])

    def answer(self, target, method):
        """The first row whose pattern is in the URL and whose method matches: (type, body)."""
        for row in self.http:
            pattern = row[0]
            if pattern not in target and pattern.lstrip(".") not in target:
                continue
            if len(row) > 3 and row[3] and row[3] != method:
                continue
            return (row[2] if len(row) > 2 else "text/plain"), row[1].encode("utf-8")
        return None


def message_id(text):
    """What replay.rs puts for `$ID`: the digits after the first `"id":`, else 0."""
    parts = text.split('"id":')
    if len(parts) < 2:
        return "0"
    m = re.match(r"\s*(\d*)", parts[1])
    return m.group(1)


def frame(opcode, payload=b""):
    n = len(payload)
    if n < 126:
        head = struct.pack("!BB", 0x80 | opcode, n)
    elif n < 65536:
        head = struct.pack("!BBH", 0x80 | opcode, 126, n)
    else:
        head = struct.pack("!BBQ", 0x80 | opcode, 127, n)
    return head + payload


def make_handler(name, port, root, fixtures):
    item_dir = os.path.realpath(os.path.join(root, "js", name))
    pages = os.path.realpath(root)

    def file_in(base, rel):
        path = os.path.realpath(os.path.join(base, rel))
        if rel and path.startswith(base + os.sep) and os.path.isfile(path):
            return path
        return None

    class Handler(http.server.BaseHTTPRequestHandler):
        protocol_version = "HTTP/1.1"

        def log_message(self, *args):
            pass

        def handle(self):
            # A client that goes away (the firmware closing a stream) is not an error.
            try:
                super().handle()
            except OSError:
                pass

        def reply(self, status, ctype, body, head=False):
            self.send_response(status)
            self.send_header("Content-Type", ctype)
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            if not head:
                self.wfile.write(body)

        def body(self):
            if "chunked" in self.headers.get("Transfer-Encoding", "").lower():
                data = b""
                while True:
                    size = int(self.rfile.readline().split(b";")[0].strip() or b"0", 16)
                    if size == 0:
                        while self.rfile.readline().strip():
                            pass
                        return data
                    data += self.rfile.read(size)
                    self.rfile.readline()
            return self.rfile.read(int(self.headers.get("Content-Length") or 0))

        def handle_any(self):
            method = self.command
            body = self.body() if method not in ("GET", "HEAD") else b""
            path = urlsplit(self.path).path
            is_ws = "websocket" in self.headers.get("Upgrade", "").lower()
            is_sse = "text/event-stream" in self.headers.get("Accept", "") or (
                path == "/events" and fixtures.sse
            )
            if method == "GET" and is_ws:
                return self.websocket()
            if method == "GET" and is_sse:
                return self.events()
            shown = f" {body[:60].decode('utf-8', 'replace')}" if body else ""
            log(port, f"{method} {self.path}{shown}")
            head = method == "HEAD"
            if method in ("GET", "HEAD"):
                if self.path == "/":
                    found = file_in(item_dir, "index.html")
                else:
                    rel = unquote(path).lstrip("/")
                    found = file_in(item_dir, rel) or file_in(pages, rel)
                if found:
                    ctype = TYPES.get(os.path.splitext(found)[1], "application/octet-stream")
                    with open(found, "rb") as f:
                        return self.reply(200, ctype, f.read(), head)
            row = fixtures.answer(self.path, method)
            if row:
                return self.reply(200, row[0], row[1], head)
            self.reply(404, "text/plain", b"not found", head)

        do_GET = do_POST = do_PUT = do_DELETE = do_HEAD = do_PATCH = handle_any

        def events(self):
            log(port, f"{self.command} {self.path}")
            log(port, "sse-open")
            self.close_connection = True
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream")
            self.send_header("Cache-Control", "no-cache")
            self.send_header("Connection", "close")
            self.end_headers()
            out = b""
            for event, data in fixtures.sse:
                out += f"event: {event}\n".encode()
                for line in data.split("\n"):
                    out += f"data: {line}\n".encode()
                out += b"\n"
            self.wfile.write(out)
            self.wfile.flush()
            # Stay open until the client goes away.
            while True:
                ready, _, _ = select.select([self.connection], [], [], 1)
                if ready and not self.connection.recv(1, 2):  # MSG_PEEK
                    return

        def send_text(self, text):
            self.wfile.write(frame(1, text.encode("utf-8")))
            self.wfile.flush()

        def websocket(self):
            key = self.headers.get("Sec-WebSocket-Key", "")
            log(port, f"{self.command} {self.path}")
            log(port, "ws-open")
            self.close_connection = True
            accept = base64.b64encode(hashlib.sha1((key + GUID).encode()).digest()).decode()
            self.send_response(101, "Switching Protocols")
            self.send_header("Upgrade", "websocket")
            self.send_header("Connection", "Upgrade")
            self.send_header("Sec-WebSocket-Accept", accept)
            self.end_headers()
            self.wfile.flush()
            for pattern, reply in fixtures.ws:
                if pattern is None:
                    self.send_text(reply)
            message, kind = b"", 0
            while True:
                head = self.rfile.read(2)
                if len(head) < 2:
                    return
                opcode, length = head[0] & 0x0F, head[1] & 0x7F
                fin, masked = head[0] & 0x80, head[1] & 0x80
                if length == 126:
                    length = struct.unpack("!H", self.rfile.read(2))[0]
                elif length == 127:
                    length = struct.unpack("!Q", self.rfile.read(8))[0]
                mask = self.rfile.read(4) if masked else b"\0\0\0\0"
                data = bytearray(self.rfile.read(length))
                for i in range(len(data)):
                    data[i] ^= mask[i % 4]
                if opcode == 8:
                    self.wfile.write(frame(8, bytes(data[:2])))
                    self.wfile.flush()
                    return
                if opcode == 9:
                    self.wfile.write(frame(10, bytes(data)))
                    self.wfile.flush()
                    continue
                if opcode == 10:
                    continue
                if opcode in (1, 2):
                    message, kind = bytes(data), opcode
                else:  # continuation
                    message += bytes(data)
                if not fin:
                    continue
                if kind != 1:
                    continue
                text = message.decode("utf-8", "replace")
                log(port, f"ws-recv {text}")
                for pattern, reply in fixtures.ws:
                    if pattern is not None and pattern in text:
                        self.send_text(reply.replace("$ID", message_id(text)))

    return Handler


class Server(socketserver.ThreadingMixIn, http.server.HTTPServer):
    daemon_threads = True
    allow_reuse_address = True
    request_queue_size = 16


def main():
    here = os.path.dirname(os.path.abspath(__file__))
    root = sys.argv[1] if len(sys.argv) > 1 else os.path.join(here, "..", "testpages")
    root = os.path.abspath(root)
    bind = os.environ.get("BIND", "127.0.0.1")
    for name, port in read_items(root):
        path = os.path.join(root, "js", name, "fixtures.json")
        if not os.path.isfile(path):
            print(f"skipping {name}: no {path}", flush=True)
            continue
        handler = make_handler(name, port, root, Fixtures(path))
        try:
            server = Server((bind, port), handler)
        except OSError as e:
            sys.exit(f"cannot listen on {bind}:{port} for {name}: {e}")
        threading.Thread(target=server.serve_forever, daemon=True).start()
        print(f"{name}: http://{bind}:{port}/", flush=True)
    # The scripts that start QEMU wait for this line (corpus_server_wait).
    print("ready", flush=True)
    while True:
        time.sleep(3600)


if __name__ == "__main__":
    main()
