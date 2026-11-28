#!/usr/bin/env python3
"""Write the third-party notice shipped with the desktop app (ADR-0009, ADR-0007).

Lists every third-party Rust crate built into the desktop app and every npm package bundled
into its UI: name, version, licence, where to get the source, and the licence texts the
package itself ships (identical texts are printed once). MPL-2.0 crates are called out with
the place to get their (unmodified) source, as MPL-2.0 requires.

Usage:
  cargo fetch --manifest-path app/src-tauri/Cargo.toml
  cargo metadata --format-version 1 --manifest-path app/src-tauri/Cargo.toml \\
    | python3 tools/third_party_notices.py --npm app/ui > app/src-tauri/THIRD_PARTY_NOTICES.md

Crates whose source is not on this machine yet (no `cargo fetch`) are listed without texts
and counted on stderr; the exit code is 1 then, so a release build never ships a notice
with texts missing.
"""

import hashlib
import json
import os
import re
import sys

# How to recognise a standard licence text, for packages that ship none of their own.
STANDARD = [
    ("Apache-2.0", lambda t: "Apache License" in t and "Version 2.0, January 2004" in t),
    ("MIT", lambda t: "Permission is hereby granted, free of charge" in t and len(t) < 1600),
    ("BSD-3-Clause", lambda t: "Redistribution and use in source and binary forms" in t and "Neither the name" in t),
    ("Zlib", lambda t: "This software is provided 'as-is', without any express or implied" in t),
    ("MPL-2.0", lambda t: "Mozilla Public License Version 2.0" in t),
]
# Which licence of a choice ("A OR B") to point to when the package ships no text.
PREFERENCE = ["Apache-2.0", "MIT", "BSD-3-Clause", "Zlib", "MPL-2.0"]

LICENCE_FILE = re.compile(r"^(LICEN[CS]E|COPYING|NOTICE|UNLICENSE|COPYRIGHT)([-._].*)?$", re.I)


def licence_files(directory):
    """Licence and notice files at the top of a package directory, sorted by name."""
    try:
        names = sorted(os.listdir(directory))
    except OSError:
        return None
    out = []
    for name in names:
        path = os.path.join(directory, name)
        if LICENCE_FILE.match(name) and os.path.isfile(path):
            try:
                with open(path, encoding="utf-8", errors="replace") as f:
                    out.append((name, f.read().strip()))
            except OSError:
                pass
    return out


def rust_packages(meta):
    """Third-party crates reachable from the workspace root through normal and build
    dependencies (dev-dependencies are not shipped), on any platform."""
    by_id = {p["id"]: p for p in meta["packages"]}
    nodes = {n["id"]: n for n in meta["resolve"]["nodes"]}
    root = meta["resolve"]["root"] or meta["workspace_members"][0]
    seen, stack = set(), [root]
    while stack:
        pid = stack.pop()
        if pid in seen:
            continue
        seen.add(pid)
        for dep in nodes[pid]["deps"]:
            kinds = {k["kind"] for k in dep["dep_kinds"]}
            if kinds - {"dev"}:
                stack.append(dep["pkg"])
    out = []
    for pid in seen:
        p = by_id[pid]
        if p["source"] is None:
            continue  # ChainTrail's own crates
        out.append(
            {
                "kind": "Rust crate",
                "name": p["name"],
                "version": p["version"],
                "licence": p.get("license") or "see licence file",
                "source": f"https://crates.io/crates/{p['name']}/{p['version']}",
                "repository": p.get("repository"),
                "authors": p.get("authors") or [],
                "dir": os.path.dirname(p["manifest_path"]),
            }
        )
    return out


def npm_packages(ui_dir):
    """Packages bundled into the UI: the lockfile's non-development entries."""
    with open(os.path.join(ui_dir, "package-lock.json"), encoding="utf-8") as f:
        lock = json.load(f)
    out = []
    for key, entry in lock["packages"].items():
        if not key or entry.get("dev") or entry.get("devOptional"):
            continue
        name = key.split("node_modules/")[-1]
        out.append(
            {
                "kind": "npm package",
                "name": name,
                "version": entry.get("version", "?"),
                "licence": entry.get("license") or "see licence file",
                "source": f"https://www.npmjs.com/package/{name}/v/{entry.get('version', '')}",
                "repository": None,
                "authors": [],
                "dir": os.path.join(ui_dir, key),
            }
        )
    return out


def main():
    args = sys.argv[1:]
    npm_dir = None
    while args:
        if args[0] == "--npm" and len(args) > 1:
            npm_dir = args[1]
            args = args[2:]
        else:
            sys.exit(__doc__)
    meta = json.load(sys.stdin)
    packages = rust_packages(meta) + (npm_packages(npm_dir) if npm_dir else [])
    packages.sort(key=lambda p: (p["kind"], p["name"].lower(), p["version"]))

    texts = {}  # digest -> (file name, text, [package labels])
    missing = []
    for p in packages:
        files = licence_files(p["dir"])
        label = f"{p['name']} {p['version']}"
        if files is None:
            missing.append(label)
            p["texts"] = []
            continue
        p["texts"] = []
        for name, text in files:
            digest = hashlib.sha256(text.encode()).hexdigest()[:12]
            texts.setdefault(digest, (name, text, []))[2].append(label)
            p["texts"].append(digest)

    # Standard texts found among the shipped ones, for packages that ship no licence file:
    # they are used under one of their licences, whose standard text is printed here.
    standard = {}
    for digest, (_, text, _) in texts.items():
        for lic, test in STANDARD:
            if lic not in standard and test(text):
                standard[lic] = digest
    for p in packages:
        if p["texts"] or p["name"] + " " + p["version"] in missing:
            continue
        options = [o.strip(" ()") for o in re.split(r"\bOR\b|/", p["licence"])]
        pick = next((lic for lic in PREFERENCE if lic in options and lic in standard), None)
        p["fallback"] = pick
        if pick:
            texts[standard[pick]][2].append(f"{p['name']} {p['version']} (standard text)")

    w = sys.stdout.write
    w("# Third-party notices\n\n")
    w(
        "ChainTrail is licensed under the Apache License 2.0 (see LICENSE). It includes the "
        "third-party software below, each under its own licence. Every component is used "
        "unmodified; its source is available at the address given.\n\n"
    )
    mpl = [p for p in packages if "MPL" in p["licence"]]
    if mpl:
        w("## Mozilla Public License 2.0 components\n\n")
        w(
            "These components are used unmodified under the Mozilla Public License 2.0. "
            "Their Source Code Form is available from the addresses below (and the "
            "repositories they name). The MPL-2.0 text is included with each of them in the "
            "licence texts at the end of this file and at https://mozilla.org/MPL/2.0/.\n\n"
        )
        for p in mpl:
            w(f"- {p['name']} {p['version']}: {p['source']}")
            if p["repository"]:
                w(f" ({p['repository']})")
            w("\n")
        w("\n")
    w(f"## Components ({len(packages)})\n\n")
    w("| Component | Version | Licence | Source | Licence texts |\n|---|---|---|---|---|\n")
    for p in packages:
        refs = ", ".join(f"[{d}](#t-{d})" for d in p["texts"])
        if not refs:
            pick = p.get("fallback")
            who = ", ".join(a.split("<")[0].strip() for a in p["authors"]) or "its authors"
            refs = (
                f"none in the package: used under {pick}, copyright {who}; standard text "
                f"[{standard[pick]}](#t-{standard[pick]})"
                if pick
                else "none in the package; see its source"
            )
        w(f"| {p['kind']}: {p['name']} | {p['version']} | {p['licence']} | {p['source']} | {refs} |\n")
    w("\n## Licence texts\n\n")
    w("Each text is printed once, with the components that ship it.\n\n")
    for digest, (name, text, users) in sorted(texts.items(), key=lambda t: t[1][2][0].lower()):
        w(f'<a id="t-{digest}"></a>\n### {name} ({digest})\n\n')
        w("Used by: " + ", ".join(users) + "\n\n")
        w("```text\n" + text.replace("```", "'''") + "\n```\n\n")
    if missing:
        sys.stderr.write(
            f"{len(missing)} packages have no source on this machine (run cargo fetch / npm ci): "
            + ", ".join(missing[:10])
            + (" …" if len(missing) > 10 else "")
            + "\n"
        )
        sys.exit(1)
    sys.stderr.write(f"{len(packages)} components, {len(texts)} distinct licence texts\n")


if __name__ == "__main__":
    main()
