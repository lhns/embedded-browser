#!/usr/bin/env python3
"""Generate crates/embedded-browser/src/psl_data.rs from the Public Suffix List.

Usage: scripts/psl-gen.py public_suffix_list.dat OUT.rs [--icann-only]
Download the list once from https://publicsuffix.org/list/public_suffix_list.dat and commit
the output; the build never fetches it. Format: see the header the script writes.
"""
import sys


def punycode_label(label):
    if label.isascii():
        return label.lower()
    return "xn--" + label.lower().encode("punycode").decode("ascii")


def parse(path, icann_only):
    version = commit = None
    rules, section = [], None
    with open(path, encoding="utf-8") as f:
        for line in f:
            line = line.strip()
            if line.startswith("// VERSION:"):
                version = line.split(":", 1)[1].strip()
            elif line.startswith("// COMMIT:"):
                commit = line.split(":", 1)[1].strip()
            elif line == "// ===BEGIN ICANN DOMAINS===":
                section = "icann"
            elif line == "// ===BEGIN PRIVATE DOMAINS===":
                section = "private"
            elif line.startswith("// ===END"):
                section = None
            elif line and not line.startswith("//") and section:
                if icann_only and section != "icann":
                    continue
                rule = line.split()[0]
                rules.append(".".join(punycode_label(l) for l in rule.split(".")))
    return version, commit, rules


class Node:
    def __init__(self):
        self.kids = {}  # label -> [flags, Node]
        # flags: rule, wildcard, exception
        self.rule = self.wildcard = self.exception = False


def build(rules):
    root = Node()
    for r in rules:
        exc = r.startswith("!")
        if exc:
            r = r[1:]
        labels = r.split(".")
        wild = labels[0] == "*"
        if wild:
            labels = labels[1:]
        n = root
        for l in reversed(labels):
            assert l != "*" and 0 < len(l) < 64, r
            n = n.kids.setdefault(l, Node())
        if exc:
            n.exception = True
        elif wild:
            n.wildcard = True
        else:
            n.rule = True
    return root


ALPHABET = "abcdefghijklmnopqrstuvwxyz0123456789-"


def pack(label):
    """6 bits per character, most significant bit first, zero padded to a byte."""
    bits = 0
    for ch in label:
        bits = bits << 6 | ALPHABET.index(ch)
    pad = -6 * len(label) % 8
    return (bits << pad).to_bytes((6 * len(label) + pad) // 8, "big")


def varint(v):
    out = bytearray()
    while v >= 0x80:
        out.append(v & 0x7F | 0x80)
        v >>= 7
    out.append(v)
    return out


def canon(n, memo):
    """A hashable form of a subtree, to share identical ones."""
    key = id(n)
    if key not in memo:
        memo[key] = tuple(
            (l, k.rule, k.wildcard, k.exception, canon(k, memo))
            for l, k in sorted(n.kids.items())
        )
    return memo[key]


def encode(root):
    blob = bytearray()
    placed = {}  # canonical children tuple -> offset
    memo = {}

    def emit(n):
        c = canon(n, memo)
        if c in placed:
            return placed[c]
        entries = []
        for l, k in sorted(n.kids.items()):
            off = emit(k) if k.kids else None
            entries.append((l, k, off))
        # Re-check: emitting children may not have placed this node (acyclic), so place now.
        node = bytearray(varint(len(entries)))
        for l, k, off in entries:
            lb = pack(l)
            simple = not (k.wildcard or k.exception) and (k.rule or k.kids)
            if simple:
                node.append(len(l) | (0x40 if k.rule else 0) | (0x80 if k.kids else 0))
                if not k.rule and not k.kids:
                    raise AssertionError
            else:
                node.append(len(l))
            node += lb
            if not simple:
                node.append(
                    (1 if k.wildcard else 0)
                    | (2 if k.exception else 0)
                    | (4 if k.kids else 0)
                    | (8 if k.rule else 0)
                )
            if k.kids:
                node += varint(off)
        placed[c] = len(blob)
        blob.extend(node)
        return placed[c]

    return blob, emit(root)


def rust_bytes(blob):
    lines, cur = [], ""
    for b in blob:
        c = chr(b)
        s = c if (c.isalnum() and b < 128) or c == "-" else "\\x%02x" % b
        if len(cur) + len(s) > 96:
            lines.append(cur)
            cur = ""
        cur += s
    lines.append(cur)
    return '\\\n'.join("    " + l for l in lines)


def main():
    args = [a for a in sys.argv[1:] if not a.startswith("--")]
    icann_only = "--icann-only" in sys.argv
    version, commit, rules = parse(args[0], icann_only)
    rules = sorted(set(rules))
    blob, root = encode(build(rules))
    sys.stderr.write(
        "%s: %d rules, %d bytes\n" % ("ICANN" if icann_only else "ICANN+PRIVATE", len(rules), len(blob))
    )
    with open(args[1], "w", newline="\n") as out:
        out.write(
            "// Generated by scripts/psl-gen.py from the Public Suffix List; do not edit.\n"
            "// List version: %s (commit %s), https://publicsuffix.org/list/public_suffix_list.dat\n"
            "// Sections: %s. %d rules, %d bytes. The list is MPL-2.0.\n"
            "// Format: see src/psl.rs.\n\n"
            "pub(crate) const ROOT: usize = %d;\n\n"
            "pub(crate) static TABLE: &[u8] = b\"\\\n%s\";\n"
            % (version, commit, "ICANN only" if icann_only else "ICANN and PRIVATE", len(rules), len(blob), root, rust_bytes(blob))
        )


main()
