#!/usr/bin/env python3
"""Fail when the fork pins drift between the root and board manifests, or when the core crate's
stylo differs from the one blitz-dom is built with (a second stylo doubles the build and
breaks type identity). Run from anywhere; needs Python 3.11+ (tomllib)."""
import pathlib
import sys
import tomllib

ROOT = pathlib.Path(__file__).resolve().parent.parent


def load(path):
    with open(path, "rb") as f:
        return tomllib.load(f)


def pins(manifest):
    return dict(load(manifest).get("patch", {}).get("crates-io", {}))


def main():
    errors = []
    root = pins(ROOT / "Cargo.toml")
    # Board-only patches (memmap2 path stand-in) are not in the root; every root pin must match
    # in every board that carries one, and the forks must be present in every board.
    for manifest in sorted((ROOT / "boards").glob("*/Cargo.toml")):
        board = pins(manifest)
        if not board:
            continue
        name = manifest.parent.name
        for crate, spec in root.items():
            if crate not in board:
                errors.append(f"{name}: [patch] missing {crate} (root pins {spec})")
            elif board[crate] != spec:
                errors.append(f"{name}: [patch] {crate} differs: {board[crate]} vs root {spec}")
        for crate, spec in board.items():
            if "git" in spec and crate not in root and crate != "fearless_simd":
                errors.append(f"{name}: git patch {crate} is not in the root")
    # fearless_simd fork: identical across the boards that carry it.
    forks = {
        m.parent.name: pins(m)["fearless_simd"]
        for m in (ROOT / "boards").glob("*/Cargo.toml")
        if "fearless_simd" in pins(m)
    }
    if len({str(v) for v in forks.values()}) > 1:
        errors.append(f"fearless_simd fork differs between boards: {forks}")

    # Core crate's direct stylo against the one blitz-dom uses, in every lock file.
    req = load(ROOT / "crates/embedded-browser/Cargo.toml")["dependencies"]["style"]["version"].lstrip("=")
    locks = [ROOT / "Cargo.lock", *sorted((ROOT / "boards").glob("*/Cargo.lock"))]
    for lock in locks:
        pkgs = load(lock)["package"]
        versions = {p["version"] for p in pkgs if p["name"] == "stylo"}
        blitz = [p for p in pkgs if p["name"] == "blitz-dom"]
        rel = lock.relative_to(ROOT)
        if not blitz:
            continue
        if len(versions) != 1:
            errors.append(f"{rel}: expected one stylo version, found {sorted(versions)}")
        for p in blitz:
            for dep in p["dependencies"]:
                parts = dep.split()
                if parts[0] == "stylo":
                    v = parts[1] if len(parts) > 1 else next(iter(versions))
                    if v != req:
                        errors.append(f"{rel}: blitz-dom uses stylo {v}, core crate pins {req}")
    for e in errors:
        print("error:", e)
    if errors:
        sys.exit(1)
    print(f"pins ok ({len(root)} root patches, stylo {req}, {len(locks)} lock files)")


main()
