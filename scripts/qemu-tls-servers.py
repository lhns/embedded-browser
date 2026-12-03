#!/usr/bin/env python3
"""The HTTPS test's servers (scripts/qemu-s3-browser.sh, mode https), in the container:

- HTTPS on 127.0.0.1:8443 (the guest's 10.0.2.2:8443) serving a directory, with the job's
  test certificate;
- an mDNS responder answering `eb-test.local` A queries with 10.0.2.2, so the guest can try a
  `.local` name. QEMU's user network may never deliver the guest's multicast query here; the
  log says whether one arrived.

Usage: qemu-tls-servers.py <dir> <cert.pem> <key.pem>
"""

import functools
import http.server
import socket
import ssl
import struct
import sys
import threading

NAME = "eb-test.local"
ANSWER = "10.0.2.2"


def https(directory, cert, key):
    handler = functools.partial(http.server.SimpleHTTPRequestHandler, directory=directory)
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 8443), handler)
    ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    ctx.load_cert_chain(cert, key)
    server.socket = ctx.wrap_socket(server.socket, server_side=True)
    print("https: listening on 127.0.0.1:8443", flush=True)
    server.serve_forever()


def qname(data, off):
    labels = []
    while data[off]:
        n = data[off]
        labels.append(data[off + 1 : off + 1 + n].decode(errors="replace"))
        off += 1 + n
    return ".".join(labels), off + 1


def mdns():
    s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM, socket.IPPROTO_UDP)
    s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    s.bind(("0.0.0.0", 5353))
    group = struct.pack("4s4s", socket.inet_aton("224.0.0.251"), socket.inet_aton("0.0.0.0"))
    s.setsockopt(socket.IPPROTO_IP, socket.IP_ADD_MEMBERSHIP, group)
    print("mdns: listening on 224.0.0.251:5353", flush=True)
    while True:
        data, peer = s.recvfrom(1500)
        if len(data) < 12:
            continue
        tid, flags, qd = struct.unpack("!HHH", data[:6])
        if flags & 0x8000 or qd < 1:
            continue
        name, off = qname(data, 12)
        qtype, qclass = struct.unpack("!HH", data[off : off + 4])
        print(f"mdns: query {name} type {qtype} from {peer}", flush=True)
        if name.lower() != NAME or qtype not in (1, 255):
            continue
        question = data[12 : off + 4]
        answer = b"\xc0\x0c" + struct.pack("!HHIH", 1, 1, 120, 4) + socket.inet_aton(ANSWER)
        reply = struct.pack("!HHHHHH", tid, 0x8400, 1, 1, 0, 0) + question + answer
        # A query from a port other than 5353 is a legacy unicast query (lwIP's): answer the
        # sender directly. Otherwise answer the group.
        dest = peer if peer[1] != 5353 else ("224.0.0.251", 5353)
        s.sendto(reply, dest)
        print(f"mdns: answered {NAME} = {ANSWER} to {dest}", flush=True)


def main():
    directory, cert, key = sys.argv[1:4]
    threading.Thread(target=mdns, daemon=True).start()
    https(directory, cert, key)


if __name__ == "__main__":
    main()
