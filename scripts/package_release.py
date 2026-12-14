#!/usr/bin/env python3
"""Create a deterministic Lazare release archive for one target.

The archive root contains the binary named ``lazare`` (``lazare.exe`` on
Windows), README.md, LICENSE and CHANGELOG.md when present.  Tar entries and
ZIP metadata use a caller-supplied mtime so rebuilding the same tag produces
identical bytes.
"""
from __future__ import annotations

import argparse
import gzip
import hashlib
import io
import re
import sys
import tarfile
import time
import zipfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SAFE_VERSION = re.compile(r"^[0-9A-Za-z][0-9A-Za-z.+_-]*$")
SAFE_TARGET = re.compile(r"^[0-9A-Za-z][0-9A-Za-z_.-]*$")
ZIP_EPOCH = 315_532_800  # 1980-01-01T00:00:00Z, the ZIP timestamp floor.


def _read(path: Path) -> bytes:
    try:
        return path.read_bytes()
    except OSError as exc:
        raise SystemExit(f"cannot read {path}: {exc}") from exc


def _entries(binary: Path, target: str) -> list[tuple[str, int, bytes]]:
    if not binary.is_file():
        raise SystemExit(f"binary not found: {binary}")
    bin_name = "lazare.exe" if "windows" in target else "lazare"
    entries: list[tuple[str, int, bytes]] = [(bin_name, 0o755, _read(binary))]
    for name in ("README.md", "LICENSE", "CHANGELOG.md"):
        path = ROOT / name
        if path.is_file():
            entries.append((name, 0o644, _read(path)))
    return entries


def write_tar_gz(path: Path, entries: list[tuple[str, int, bytes]], mtime: int) -> None:
    mtime = max(0, min(mtime, 0xFFFF_FFFF))
    with path.open("wb") as raw:
        with gzip.GzipFile(filename="", mode="wb", fileobj=raw, mtime=mtime,
                           compresslevel=9) as gz:
            with tarfile.open(fileobj=gz, mode="w",
                              format=tarfile.USTAR_FORMAT) as tar:
                for name, mode, data in entries:
                    info = tarfile.TarInfo(name)
                    info.size = len(data)
                    info.mode = mode
                    info.mtime = mtime
                    info.uid = 0
                    info.gid = 0
                    info.uname = ""
                    info.gname = ""
                    tar.addfile(info, io.BytesIO(data))


def write_zip(path: Path, entries: list[tuple[str, int, bytes]], mtime: int) -> None:
    stamp = time.gmtime(max(mtime, ZIP_EPOCH))[:6]
    with zipfile.ZipFile(path, "w", compression=zipfile.ZIP_DEFLATED,
                         compresslevel=9) as zf:
        for name, mode, data in entries:
            info = zipfile.ZipInfo(name, date_time=stamp)
            info.compress_type = zipfile.ZIP_DEFLATED
            info.create_system = 3
            info.external_attr = (0o100000 | mode) << 16
            zf.writestr(info, data)


def sha256(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as fh:
        for block in iter(lambda: fh.read(1 << 20), b""):
            digest.update(block)
    return digest.hexdigest()


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--version", required=True)
    parser.add_argument("--target", required=True)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--out", type=Path, default=Path("dist"))
    parser.add_argument("--mtime", type=int, default=0,
                        help="Unix timestamp for all archive entries (default 0)")
    args = parser.parse_args()

    version = args.version.removeprefix("v")
    if not SAFE_VERSION.fullmatch(version):
        parser.error(f"unsafe version string: {args.version!r}")
    if not SAFE_TARGET.fullmatch(args.target):
        parser.error(f"unsafe target string: {args.target!r}")

    suffix = ".zip" if "windows" in args.target else ".tar.gz"
    args.out.mkdir(parents=True, exist_ok=True)
    archive = args.out / f"lazare-{version}-{args.target}{suffix}"
    entries = _entries(args.binary, args.target)

    if suffix == ".zip":
        write_zip(archive, entries, args.mtime)
    else:
        write_tar_gz(archive, entries, args.mtime)

    print(f"ARCHIVE {archive}")
    print(f"SHA256 {sha256(archive)}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
