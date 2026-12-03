#!/usr/bin/env bash
# A throwaway test CA and a server certificate for the HTTPS tests in QEMU, made per run, never
# committed: the guest sees the host as 10.0.2.2, and eb-test.local through the mDNS responder
# (scripts/qemu-tls-servers.py). The CA goes into the test images' certificate bundle only.
# Usage: scripts/tls-test-certs.sh <dir>   writes ca.pem, server.pem and server.key there
set -euo pipefail
tls=$1
rm -rf "$tls" && mkdir -p "$tls"
MSYS_NO_PATHCONV=1 openssl req -x509 -newkey rsa:2048 -nodes -days 7 -subj "/CN=embedded-browser test CA" \
  -addext "basicConstraints=critical,CA:TRUE" -addext "keyUsage=critical,keyCertSign,cRLSign" \
  -keyout "$tls/ca.key" -out "$tls/ca.pem" 2>/dev/null
MSYS_NO_PATHCONV=1 openssl req -newkey rsa:2048 -nodes -subj "/CN=10.0.2.2" \
  -keyout "$tls/server.key" -out "$tls/server.csr" 2>/dev/null
printf '%s\n' "subjectAltName=IP:10.0.2.2,DNS:eb-test.local" "basicConstraints=CA:FALSE" \
  "extendedKeyUsage=serverAuth" > "$tls/ext.cnf"
openssl x509 -req -days 7 -in "$tls/server.csr" -CA "$tls/ca.pem" -CAkey "$tls/ca.key" -CAcreateserial \
  -extfile "$tls/ext.cnf" -out "$tls/server.pem" 2>/dev/null
chmod -R a+r "$tls"
