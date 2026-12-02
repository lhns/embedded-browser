#!/usr/bin/env python3
"""Attribute a firmware's flash image to libraries from the GNU ld map file (C side; the Rust
side is one LTO object, split by crate in size-attribution.py).

Usage: map-attribution.py firmware.map [--require group ...] [--forbid group ...]

Counts the input sections of the output sections that end up in the app image: flash text and
rodata, IRAM code, DRAM and RTC initialised data (bss and noinit are not in the image). Groups
are by archive (`libmbedcrypto.a`); the certificate bundle is its own row (the embedded
`x509_crt_bundle` object). `--require` fails (exit 1) if a group links nothing, `--forbid` if
it links anything: the checks that the image contains what the numbers claim.
"""

import argparse
import re
import sys
from collections import defaultdict

# Group -> archive basenames (without lib and .a); the first match wins, order matters.
GROUPS = [
    ("cert bundle", None),  # the x509_crt_bundle object, matched below
    ("Wi-Fi (esp_wifi, blobs, wpa_supplicant, phy)", (
        "esp_wifi", "net80211", "pp", "core", "mesh", "espnow", "smartconfig", "wapi",
        "wpa_supplicant", "coexist", "phy", "esp_phy", "btbb", "esp_coex",
    )),
    ("esp-hosted / esp_wifi_remote (P4 to C6)", (
        "espressif__esp_wifi_remote", "espressif__esp_hosted", "protobuf-c", "espressif__eppp_link",
        "sdmmc", "esp_driver_sdmmc", "esp_driver_sdio", "msg_codec",
    )),
    ("mbedTLS", ("mbedtls", "mbedx509", "mbedcrypto", "everest", "p256m", "tfpsacrypto")),
    ("esp-tls, esp_http_client, tcp_transport", ("esp-tls", "esp_http_client", "tcp_transport", "http_parser")),
    ("mDNS component", ("espressif__mdns", "mdns")),
    ("lwIP", ("lwip",)),
    ("Ethernet (esp_eth)", ("esp_eth",)),
    ("esp_netif, esp_event", ("esp_netif", "esp_event")),
    ("LCD (esp_lcd, board panel)", ("esp_lcd", "eb_board", "espressif__esp_lcd_qemu_rgb")),
    ("I2C (touch)", ("esp_driver_i2c",)),
    ("newlib, libgcc, libstdc++", ("c", "m", "gcc", "stdc++", "newlib", "g", "nosys")),
]

# Output sections loaded from the image; bss, noinit and the linker's placeholders are not.
IMAGE_SECTIONS = re.compile(r"^\.(flash|iram|dram0\.data|rtc|tcm|lp)")
EXCLUDE = re.compile(r"bss|noinit|noload|dummy|heap|reserved")

ENTRY = re.compile(r"^ (\S+)?\s+0x([0-9a-f]+)\s+0x([0-9a-f]+)\s+(.+)$")
CONT = re.compile(r"^\s+0x([0-9a-f]+)\s+0x([0-9a-f]+)\s+(.+)$")
OUTSEC = re.compile(r"^(\.\S+)(?:\s+0x([0-9a-f]+)\s+0x([0-9a-f]+))?")


def kind_of(outsec: str) -> str:
    if outsec.startswith(".flash.text") or outsec.startswith(".flash.appdesc"):
        return "flash text"
    if outsec.startswith(".flash"):
        return "flash rodata"
    if outsec.startswith(".iram") or outsec.startswith(".tcm.text") or outsec.startswith(".rtc.text"):
        return "IRAM"
    return "DRAM data"


def group_of(src: str) -> tuple[str, str]:
    """(group, archive) of an input file like /p/libmbedtls.a(x509_crt_bundle.S.obj)."""
    m = re.match(r"(.*?)\((.*)\)$", src)
    if not m:
        name = src.rsplit("/", 1)[-1]
        if name.endswith(".o") and ("rcgu" in name or "symbols" in name or "rust" in src):
            return "Rust (one LTO object: engine, std, esp-idf-svc)", name
        return "other objects", name
    archive, obj = m.group(1).rsplit("/", 1)[-1], m.group(2)
    if "x509_crt_bundle" in obj:
        return "cert bundle", archive
    base = re.sub(r"^lib|\.a$", "", archive)
    if base.startswith("eh_"):  # esp-hosted's own libraries (eh_proto_v2, eh_host_*)
        return "esp-hosted / esp_wifi_remote (P4 to C6)", archive
    for group, names in GROUPS:
        if names and base in names:
            return group, archive
    if base.startswith("rquickjs_sys"):
        return "QuickJS-ng (C, rquickjs-sys)", archive
    if base.startswith("rust") or base.startswith("std") or "rlib" in archive:
        return "Rust (one LTO object: engine, std, esp-idf-svc)", archive
    return "ESP-IDF other (kernel, drivers, heap, ...)", archive


def parse(path):
    """Input sections of the image's output sections as (outsec, address, size, file)."""
    entries = []
    outsec = None
    pending = None  # input section name waiting for its address line
    in_map = False
    with open(path, errors="replace") as f:
        for line in f:
            line = line.rstrip("\n")
            if not in_map:
                in_map = line.startswith("Linker script and memory map")
                continue
            if line.startswith("."):
                m = OUTSEC.match(line)
                outsec = m.group(1) if m else None
                pending = None
                continue
            if outsec is None or not IMAGE_SECTIONS.match(outsec) or EXCLUDE.search(outsec):
                continue
            if pending is not None:
                m = CONT.match(line)
                pending = None
                if m:
                    entries.append((outsec, int(m.group(1), 16), int(m.group(2), 16), m.group(3)))
                continue
            m = ENTRY.match(line)
            if m and m.group(1) and not m.group(1).startswith("*"):
                entries.append((outsec, int(m.group(2), 16), int(m.group(3), 16), m.group(4)))
                continue
            m = re.match(r"^ (\.\S+|COMMON)$", line)
            if m:
                pending = m.group(1)
    return entries


def attribute(entries):
    """Sizes per group, archive and object of interest. Merged sections (strings, `.str1.1`)
    are listed at their pre-merge size and overlap; each entry counts only the bytes it adds
    past what the entries before it (by address) already cover."""
    by_group = defaultdict(lambda: defaultdict(int))
    by_archive = defaultdict(int)
    by_object = defaultdict(int)
    covered = {}
    for outsec, addr, size, src in sorted(entries, key=lambda e: (e[0], e[1])):
        src = src.strip()
        if size == 0 or src.startswith("load address") or src.startswith("0x"):
            continue
        end = covered.get(outsec, 0)
        covered[outsec] = max(end, addr + size)
        size = max(0, addr + size - max(addr, end))
        if size == 0:
            continue
        group, archive = group_of(src)
        by_group[group][kind_of(outsec)] += size
        by_archive[archive] += size
        if "x509_crt_bundle" in src or "dns.c" in src or "esp_crt_bundle" in src:
            by_object[src.rsplit("/", 1)[-1]] += size
    return by_group, by_archive, by_object


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("map")
    ap.add_argument("--require", nargs="*", default=[])
    ap.add_argument("--forbid", nargs="*", default=[])
    ap.add_argument("--top", type=int, default=25)
    args = ap.parse_args()
    by_group, by_archive, by_object = attribute(parse(args.map))
    kinds = ["flash text", "flash rodata", "IRAM", "DRAM data"]
    print(f"{'group':48} " + " ".join(f"{k + ' KB':>15}" for k in kinds) + f" {'total KB':>10}")
    total = defaultdict(int)
    for group, k in sorted(by_group.items(), key=lambda kv: -sum(kv[1].values())):
        print(f"{group[:48]:48} " + " ".join(f"{k[x] / 1024:15.1f}" for x in kinds)
              + f" {sum(k.values()) / 1024:10.1f}")
        for x in kinds:
            total[x] += k[x]
    print(f"{'total (input sections in the image)':48} " + " ".join(f"{total[x] / 1024:15.1f}" for x in kinds)
          + f" {sum(total.values()) / 1024:10.1f}")
    print(f"\nTop {args.top} archives and objects (KB in the image)")
    for name, size in sorted(by_archive.items(), key=lambda kv: -kv[1])[: args.top]:
        print(f"  {name[:60]:60} {size / 1024:9.1f}")
    print("\nObjects of interest (bundle, bundle code, lwIP DNS incl. mDNS queries)")
    for name, size in sorted(by_object.items()):
        print(f"  {name[:60]:60} {size / 1024:9.1f}")

    status = 0
    for want in args.require:
        hit = [g for g in by_group if g.lower().startswith(want.lower()) and sum(by_group[g].values())]
        if not hit:
            print(f"map-attribution: required group '{want}' links nothing", file=sys.stderr)
            status = 1
    for no in args.forbid:
        hit = [g for g in by_group if g.lower().startswith(no.lower()) and sum(by_group[g].values())]
        if hit:
            print(f"map-attribution: group '{no}' is linked but should not be", file=sys.stderr)
            status = 1
    sys.exit(status)


if __name__ == "__main__":
    main()
