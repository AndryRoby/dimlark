#!/usr/bin/env python3
"""Build the release archive of dimlark (standard library only).

usage: python scripts/package.py --target-dir target/release --out dist [--draft]
       python scripts/package.py --self-test

Writes to --out:
  dimlark-<version>-windows-x64.zip   dimlark.exe, README.md, LICENSE, CHANGELOG.md, PRIVACY.md,
                                      docs/config.md, docs/limits.md, docs/performance.md, SHA256SUMS
  SHA256SUMS                          the checksum of the zip
  RELEASE_NOTES.md                    the section of CHANGELOG.md for this version, then a fixed install part

The archive is deterministic: fixed entry order, fixed timestamps (SOURCE_DATE_EPOCH, else 2026-01-01 00:00),
fixed compression level. A missing document stops the build; --draft packs only the documents that exist
(used while the documents are still being written; the exe inside is the same).
"""
import argparse
import hashlib
import os
import re
import sys
import tempfile
import time
import zipfile

ROOT = os.path.normpath(os.path.join(os.path.dirname(os.path.abspath(__file__)), ".."))
EXES = ["dimlark.exe"]
INSTALL = (
    "### Install\n\n"
    "Unpack the zip and run dimlark.exe. The exe is not code signed. If SmartScreen stops it, click "
    '"More info", then "Run anyway". Check the download with Get-FileHash against SHA256SUMS.\n\n'
    "Not affiliated with Twinkle Tray, Monitorian, Microsoft or any monitor maker."
)
DOCS = ["README.md", "LICENSE", "CHANGELOG.md", "PRIVACY.md", "docs/config.md", "docs/limits.md", "docs/performance.md"]


def sha256(data):
    return hashlib.sha256(data).hexdigest()


def read(path):
    with open(path, "rb") as f:
        return f.read()


def version(root):
    text = read(os.path.join(root, "Cargo.toml")).decode("utf-8")
    m = re.search(r'^version\s*=\s*"([^"]+)"', text, re.M)
    if not m:
        raise SystemExit("no version in Cargo.toml")
    return m.group(1)


def release_notes(root, ver):
    path = os.path.join(root, "CHANGELOG.md")
    if not os.path.exists(path):
        raise SystemExit("CHANGELOG.md is missing")
    text = read(path).decode("utf-8")
    m = re.search(r"^##\s+\[?v?" + re.escape(ver) + r"\b.*?$(.*?)(?=^##\s|\Z)", text, re.M | re.S)
    if not m or not m.group(1).strip():
        raise SystemExit(f"CHANGELOG.md has no section for version {ver}")
    return m.group(1).strip() + "\n\n" + INSTALL + "\n"


def date_time():
    epoch = os.environ.get("SOURCE_DATE_EPOCH")
    if epoch:
        t = time.gmtime(int(epoch))[:6]
        return (max(t[0], 1980),) + t[1:]
    return (2026, 1, 1, 0, 0, 0)


def build(target_dir, out, root=ROOT, draft=False):
    ver = version(root)
    files = {}
    for name in EXES:
        files[name] = read(os.path.join(target_dir, name))
    docs = []
    for name in DOCS:
        path = os.path.join(root, *name.split("/"))
        if draft and not os.path.exists(path):
            print(f"draft: {name} is missing and is left out")
            continue
        files[name] = read(path)
        docs.append(name)
    names = EXES + docs
    sums = "".join(f"{sha256(files[n])}  {n}\n" for n in names)
    files["SHA256SUMS"] = sums.encode("utf-8")
    os.makedirs(out, exist_ok=True)
    zip_name = f"dimlark-{ver}-windows-x64.zip"
    zip_path = os.path.join(out, zip_name)
    stamp = date_time()
    with zipfile.ZipFile(zip_path, "w", zipfile.ZIP_DEFLATED, compresslevel=9) as z:
        for name in names + ["SHA256SUMS"]:
            info = zipfile.ZipInfo(name, stamp)
            info.compress_type = zipfile.ZIP_DEFLATED
            info.external_attr = 0o644 << 16
            z.writestr(info, files[name], compress_type=zipfile.ZIP_DEFLATED, compresslevel=9)
    with open(os.path.join(out, "SHA256SUMS"), "w", encoding="utf-8", newline="\n") as f:
        f.write(f"{sha256(read(zip_path))}  {zip_name}\n")
    with open(os.path.join(out, "RELEASE_NOTES.md"), "w", encoding="utf-8", newline="\n") as f:
        f.write(release_notes(root, ver))
    return zip_path


def self_test():
    with tempfile.TemporaryDirectory() as tmp:
        root = os.path.join(tmp, "root")
        target = os.path.join(tmp, "target")
        out = os.path.join(tmp, "out")
        os.makedirs(os.path.join(root, "docs"))
        os.makedirs(target)
        with open(os.path.join(root, "Cargo.toml"), "w", encoding="utf-8", newline="\n") as f:
            f.write('[package]\nname = "dimlark"\nversion = "1.2.3"\n')
        for name in DOCS:
            with open(os.path.join(root, *name.split("/")), "wb") as f:
                f.write(b"doc " + name.encode())
        with open(os.path.join(root, "CHANGELOG.md"), "w", encoding="utf-8", newline="\n") as f:
            f.write("# Changelog\n\n## [1.2.3] - 2026-01-01\n\n### Added\n\n- A thing.\n\n## [1.2.2] - 2025-01-01\n\n- Old.\n")
        for name in EXES:
            with open(os.path.join(target, name), "wb") as f:
                f.write(b"fake " + name.encode())
        first = build(target, out, root)
        data = read(first)
        build(target, out, root)
        assert read(first) == data, "archive is not deterministic"
        assert os.path.basename(first) == "dimlark-1.2.3-windows-x64.zip", first
        with zipfile.ZipFile(first) as z:
            assert z.namelist() == EXES + DOCS + ["SHA256SUMS"], z.namelist()
            sums = z.read("SHA256SUMS").decode("utf-8").splitlines()
            assert len(sums) == len(EXES + DOCS)
            for line in sums:
                digest, name = line.split("  ", 1)
                assert sha256(z.read(name)) == digest, name
        top = read(os.path.join(out, "SHA256SUMS")).decode("utf-8").strip()
        assert top == f"{sha256(data)}  {os.path.basename(first)}", top
        notes = read(os.path.join(out, "RELEASE_NOTES.md")).decode("utf-8")
        assert notes.startswith("### Added") and notes.endswith(INSTALL + "\n"), "release notes: what is new first, the install part last"
        assert "### Added" in notes and "Old." not in notes, "release notes are not the section of this version"
        # a missing document stops a normal build, a draft leaves it out
        os.remove(os.path.join(root, "PRIVACY.md"))
        try:
            build(target, out, root)
            raise AssertionError("a missing document must stop the build")
        except FileNotFoundError:
            pass
        build(target, out, root, draft=True)
        with zipfile.ZipFile(first) as z:
            assert "PRIVACY.md" not in z.namelist()
    print("self-test ok")


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("--target-dir")
    p.add_argument("--out")
    p.add_argument("--draft", action="store_true")
    p.add_argument("--self-test", action="store_true")
    a = p.parse_args()
    if a.self_test:
        self_test()
        return 0
    if not a.target_dir or not a.out:
        p.error("--target-dir and --out are required")
    print(build(a.target_dir, a.out, draft=a.draft))
    return 0


if __name__ == "__main__":
    sys.exit(main())
