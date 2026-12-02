#!/usr/bin/env python3
"""Local servers for the on-device stream test (boards/s3-qemu-browser `stream_selftest`):
an SSE endpoint on :8001 and a WebSocket echo on :8002, bound to 127.0.0.1 (QEMU reaches them
as 10.0.2.2). The SSE body echoes the request's Cookie header; the WebSocket handshake sets a
cookie, echoes the offered subprotocol, echoes messages and answers a close frame."""
import base64, hashlib, socket, struct, sys, threading, time

def read_head(c):
    data = b""
    while b"\r\n\r\n" not in data:
        d = c.recv(4096)
        if not d:
            return None
        data += d
    return data.decode("latin1")

def header(head, name):
    for line in head.split("\r\n")[1:]:
        k, _, v = line.partition(":")
        if k.strip().lower() == name:
            return v.strip()
    return None

def sse(c):
    head = read_head(c)
    cookie = header(head, "cookie")
    c.sendall(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nSet-Cookie: s=1\r\nConnection: close\r\n\r\n")
    c.sendall(f"data: cookie={cookie}\n\n".encode())
    time.sleep(0.3)
    c.sendall(b"data: second\n\n")
    time.sleep(0.2)
    c.close()

def recv_exact(c, n):
    b = b""
    while len(b) < n:
        d = c.recv(n - len(b))
        if not d:
            raise EOFError
        b += d
    return b

def frame(op, payload):
    return bytes([0x80 | op, len(payload)]) + payload if len(payload) < 126 else bytes([0x80 | op, 126]) + struct.pack(">H", len(payload)) + payload

def ws(c):
    head = read_head(c)
    key = header(head, "sec-websocket-key")
    accept = base64.b64encode(hashlib.sha1((key + "258EAFA5-E914-47DA-95CA-C5AB0DC85B11").encode()).digest()).decode()
    proto = header(head, "sec-websocket-protocol")
    out = f"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\nSet-Cookie: w=1\r\n"
    if proto:
        out += f"Sec-WebSocket-Protocol: {proto.split(',')[0].strip()}\r\n"
    c.sendall((out + "\r\n").encode())
    try:
        while True:
            b0, b1 = recv_exact(c, 2)
            n = b1 & 0x7F
            if n == 126:
                n = struct.unpack(">H", recv_exact(c, 2))[0]
            mask = recv_exact(c, 4) if b1 & 0x80 else b"\0\0\0\0"
            data = bytes(x ^ mask[i % 4] for i, x in enumerate(recv_exact(c, n)))
            op = b0 & 0x0F
            if op in (1, 2):
                c.sendall(frame(op, data))
            elif op == 9:
                c.sendall(frame(10, data))
            elif op == 8:
                c.sendall(frame(8, data[:2]))
                break
    except EOFError:
        pass
    c.close()

def serve(port, handler):
    s = socket.socket()
    s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    s.bind(("127.0.0.1", port))
    s.listen(4)
    while True:
        c, _ = s.accept()
        threading.Thread(target=handler, args=(c,), daemon=True).start()

threading.Thread(target=serve, args=(8001, sse), daemon=True).start()
serve(8002, ws)
