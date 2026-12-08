#!/usr/bin/env python3
"""Inflate every chunk of an EWF-E01 image into its raw twin (H-46/C.7).

The reader understands the classic EWF v1 layout used by the Part O benchmark:
13-byte segment header, 76-byte section descriptors, one volume section, one
sectors section and one or more table sections.  Compressed chunks are zlib
streams; stored chunks are followed by a 4-byte Adler-32 trailer and may be
shorter for the final chunk.

usage: e01raw.py E01 OUT [--expect-e01-sha256 HEX] [--expect-raw-sha256 HEX]
                     [--print-raw-sha256]

The E01 hash is verified before any output is written; a mismatch is an error
rather than a benchmark result.  The raw twin is written atomically and its
MD5/SHA-256 are printed so the caller can compare with the pinned value.
"""
import argparse
import hashlib
import os
import struct
import sys
import zlib


def parse_args() -> argparse.Namespace:
    ap = argparse.ArgumentParser()
    ap.add_argument("e01")
    ap.add_argument("out")
    ap.add_argument("--expect-e01-sha256", default=None)
    ap.add_argument("--expect-raw-sha256", default=None)
    ap.add_argument("--print-raw-sha256", action="store_true")
    return ap.parse_args()


def sha256_file(path: str) -> str:
    h = hashlib.sha256()
    with open(path, "rb") as fh:
        while True:
            block = fh.read(1 << 20)
            if not block:
                break
            h.update(block)
    return h.hexdigest()


def parse_sections(data: bytes):
    off = 13
    secs = []
    while True:
        if off + 76 > len(data):
            raise SystemExit(f"truncated section descriptor at {off}")
        typ = data[off : off + 16].rstrip(b"\0").decode("latin-1")
        nxt, size = struct.unpack("<QQ", data[off + 16 : off + 32])
        secs.append((typ, off, nxt, size))
        if typ in ("done", "next") or nxt == off or nxt >= len(data):
            break
        off = nxt
    return secs


def main() -> int:
    args = parse_args()
    actual = sha256_file(args.e01)
    if args.expect_e01_sha256 and actual != args.expect_e01_sha256:
        print(
            f"FATAL: {args.e01} sha256 {actual} does not match the pinned "
            f"{args.expect_e01_sha256}",
            file=sys.stderr,
        )
        return 1
    data = open(args.e01, "rb").read()
    secs = parse_sections(data)
    volumes = [s for s in secs if s[0] == "volume"]
    sectors = [s for s in secs if s[0] == "sectors"]
    tables = [s for s in secs if s[0] == "table"]
    if not volumes or not sectors or not tables:
        print("FATAL: EWF image lacks volume/sectors/table sections", file=sys.stderr)
        return 1
    vol = volumes[0]
    body = data[vol[1] + 76 : vol[1] + vol[3]]
    if len(body) < 24:
        print("FATAL: short EWF volume section", file=sys.stderr)
        return 1
    _media_type, _chunk_count, spc, bps, nsectors = struct.unpack(
        "<B3xIIIQ", body[:24]
    )
    csz = spc * bps
    total = nsectors * bps
    if csz <= 0 or total <= 0:
        print("FATAL: implausible EWF geometry", file=sys.stderr)
        return 1

    # The benchmark image has one table per segment.  Join the tables in file
    # order; each entry is relative to its table's base offset.
    entries = []
    for _typ, off, _nxt, size in tables:
        if size < 24:
            continue
        count = struct.unpack("<I", data[off + 76 : off + 80])[0]
        base = struct.unpack("<Q", data[off + 84 : off + 92])[0]
        raw = data[off + 100 : off + 100 + 4 * count]
        if len(raw) != 4 * count:
            print("FATAL: short EWF table", file=sys.stderr)
            return 1
        for (entry,) in struct.iter_unpack("<I", raw):
            entries.append((base + (entry & 0x7FFF_FFFF), entry & 0x8000_0000))
    if not entries:
        print("FATAL: EWF image has no chunk entries", file=sys.stderr)
        return 1

    sectors_end = sectors[0][1] + sectors[0][3]
    tmp = args.out + ".tmp"
    md5 = hashlib.md5()
    sha = hashlib.sha256()
    written = 0
    short = 0
    with open(tmp, "wb") as out:
        for i, (start, compressed) in enumerate(entries):
            end = entries[i + 1][0] if i + 1 < len(entries) else sectors_end
            raw = data[start:end]
            try:
                chunk = zlib.decompress(raw) if compressed else raw[:csz]
            except zlib.error as exc:
                print(f"FATAL: chunk {i} at {start}: {exc}", file=sys.stderr)
                return 1
            need = min(csz, total - written)
            chunk = chunk[:need]
            if len(chunk) != need:
                short += 1
            out.write(chunk)
            md5.update(chunk)
            sha.update(chunk)
            written += len(chunk)
    if written != total:
        os.unlink(tmp)
        print(
            f"FATAL: wrote {written} bytes, expected {total}", file=sys.stderr
        )
        return 1
    os.replace(tmp, args.out)
    raw_sha = sha.hexdigest()
    print("e01_sha256", actual)
    print("raw_bytes", written, "short_chunks", short)
    print("raw_md5", md5.hexdigest())
    print("raw_sha256", raw_sha)
    if args.expect_raw_sha256 and raw_sha != args.expect_raw_sha256:
        print(
            f"FATAL: raw twin sha256 {raw_sha} does not match the pinned "
            f"{args.expect_raw_sha256}",
            file=sys.stderr,
        )
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
