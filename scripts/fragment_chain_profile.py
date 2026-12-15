#!/usr/bin/env python3
"""D-131: measure multi-fragment PNG recovery on a synthetic FAT32 corpus.

Each case plants one real corpus image in a 64 MiB FAT32 volume as N fragments
cut at random cluster boundaries. Between the fragments, in ascending order,
sit 1..12 clusters of unrelated mid-file pieces of other corpus images, which
is what a fragmented FAT volume really holds in its gaps. The ground truth is
the SHA-256 of the original file.

The same corpus is scanned twice, with `--fragment-recovery` alone (B-06 as it
was) and with `--max-fragments N`, so the table shows what the chain stage adds
and whether it ever emits a stitch that is not the original (a splice).

`--idat-chunk BYTES` re-encodes the PNG corpus with IDAT chunks of that size
before planting. libpng writes 8 KiB chunks by default; Pillow writes about
64 KiB. Two cuts inside one chunk are not assembled, so recall depends on it.

Usage:
    python3 scripts/fragment_chain_profile.py \
        --lazare target/release/lazare --corpus bench/corpus \
        --work target/frag_chain --seeds 2 --idat-chunk 8192 \
        --out bench/results/d131_png_chain_profile.json
"""

from __future__ import annotations

import argparse
import hashlib
import json
import random
import shutil
import struct
import sys
import zlib
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from review_repro import (  # noqa: E402
    _fat32_free_volume,
    _plant,
    run_lazare,
)

CLUSTER = 4096
GAP_MAX = 12
BASE_ARGS = [
    "--min-size",
    "1",
    "--fragment-recovery",
    "--max-gap",
    "16",
    "--max-frag-candidates",
    "4096",
    "--frag-time-limit",
    "5000",
    "--validate",
    "decode",
]


def sha256(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def rechunk_png(data: bytes, size: int) -> bytes:
    """The same PNG with its IDAT data cut into chunks of `size` bytes."""
    out = [data[:8]]
    idat = bytearray()
    pos = 8
    placed = False
    while pos + 12 <= len(data):
        (length,) = struct.unpack(">I", data[pos : pos + 4])
        ctype = data[pos + 4 : pos + 8]
        body = data[pos + 8 : pos + 8 + length]
        end = pos + 12 + length
        if ctype == b"IDAT":
            idat += body
        else:
            if idat and not placed and ctype == b"IEND":
                for start in range(0, len(idat), size):
                    out.append(chunk(b"IDAT", bytes(idat[start : start + size])))
                placed = True
            out.append(data[pos:end])
        pos = end
    return b"".join(out)


def chunk(ctype: bytes, body: bytes) -> bytes:
    crc = zlib.crc32(ctype + body) & 0xFFFFFFFF
    return struct.pack(">I", len(body)) + ctype + body + struct.pack(">I", crc)


def load_corpus(corpus: Path, idat_chunk: int | None) -> dict[str, list[tuple[str, bytes]]]:
    out: dict[str, list[tuple[str, bytes]]] = {"png": [], "jpeg": []}
    for kind, suffix in (("png", ".png"), ("jpeg", ".jpg")):
        for path in sorted((corpus / kind).iterdir()):
            if path.suffix != suffix:
                continue
            data = path.read_bytes()
            if len(data) < 30000 or "interlaced" in path.name or "cmyk" in path.name:
                continue
            if kind == "png" and idat_chunk:
                data = rechunk_png(data, idat_chunk)
            out[kind].append((path.name, data))
    return out


def decoy(rng: random.Random, pool: list[bytes], clusters: int) -> bytes:
    out = bytearray()
    while len(out) < clusters * CLUSTER:
        data = pool[rng.randrange(len(pool))]
        start = rng.randrange(1, len(data) // CLUSTER) * CLUSTER
        out += data[start : start + CLUSTER * rng.randrange(1, 4)]
    return bytes(out[: clusters * CLUSTER])


def build(path: Path, target: bytes, pieces: int, rng: random.Random, pool: list[bytes]):
    clusters = (len(target) + CLUSTER - 1) // CLUSTER
    if clusters < pieces * 2:
        return None
    cuts = sorted(rng.sample(range(1, clusters), pieces - 1))
    bounds = [0] + cuts + [clusters]
    image, meta = _fat32_free_volume()
    cluster = 10 + rng.randrange(0, 64)
    for index in range(pieces):
        lo = bounds[index] * CLUSTER
        hi = min(bounds[index + 1] * CLUSTER, len(target))
        _plant(image, meta, cluster, target[lo:hi])
        cluster += (hi - lo + CLUSTER - 1) // CLUSTER
        if index + 1 < pieces:
            gap = rng.randrange(1, GAP_MAX + 1)
            _plant(image, meta, cluster, decoy(rng, pool, gap))
            cluster += gap
    path.write_bytes(bytes(image))
    return cuts


def chunk_sizes(data: bytes) -> list[tuple[int, int]]:
    pos, out = 8, []
    while pos + 12 <= len(data):
        (length,) = struct.unpack(">I", data[pos : pos + 4])
        out.append((pos, pos + 12 + length))
        pos += 12 + length
    return out


def two_cuts_in_one_chunk(data: bytes, cuts: list[int]) -> bool:
    """Whether the layout hits the documented limit (a chunk cut twice)."""
    seen: set[int] = set()
    for cut in cuts:
        for index, (lo, hi) in enumerate(chunk_sizes(data)):
            if lo < cut * CLUSTER < hi:
                if index in seen:
                    return True
                seen.add(index)
    return False


def scan_case(lazare: Path, image: Path, work: Path, extra: list[str], truth: str) -> dict:
    sub = work / f"run-{image.stem}-{len(extra)}"
    sub.mkdir(parents=True, exist_ok=True)
    report = run_lazare(lazare, image, sub, BASE_ARGS + extra, timeout=120).report or {}
    files = report.get("files", [])
    stitched = [f for f in files if f.get("source") == "bgc"]
    return {
        "exact": any(f.get("sha256") == truth for f in files),
        "stitches": len(stitched),
        "splices": sum(1 for f in stitched if f.get("sha256") != truth),
    }


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("--lazare", type=Path, required=True)
    ap.add_argument("--corpus", type=Path, default=Path("bench/corpus"))
    ap.add_argument("--work", type=Path, required=True)
    ap.add_argument("--seeds", type=int, default=2)
    ap.add_argument("--idat-chunk", type=int, default=None)
    ap.add_argument("--fragments", type=int, nargs="+", default=[2, 3, 4])
    ap.add_argument("--out", type=Path)
    args = ap.parse_args()

    shutil.rmtree(args.work, ignore_errors=True)
    args.work.mkdir(parents=True)
    corpus = load_corpus(args.corpus, args.idat_chunk)
    pool = [data for kind in corpus.values() for _, data in kind]
    rows = []
    for kind in ("png", "jpeg"):
        for name, target in corpus[kind]:
            truth = sha256(target)
            for pieces in args.fragments:
                for seed in range(args.seeds):
                    rng = random.Random(f"{name}-{pieces}-{seed}")
                    image = args.work / f"{Path(name).stem}-{pieces}-{seed}.img"
                    cuts = build(image, target, pieces, rng, pool)
                    if cuts is None:
                        continue
                    base = scan_case(args.lazare, image, args.work, [], truth)
                    chain = scan_case(
                        args.lazare, image, args.work, ["--max-fragments", str(pieces)], truth
                    )
                    limit = kind == "png" and two_cuts_in_one_chunk(target, cuts)
                    rows.append(
                        {
                            "type": kind,
                            "file": name,
                            "fragments": pieces,
                            "seed": seed,
                            "b06": base,
                            "chain": chain,
                            "documented_limit": limit,
                        }
                    )
                    image.unlink()
    print(f"{'type':5} {'N':>2} {'cases':>5} {'B-06':>5} {'chain':>5} {'splices':>7} {'by limit':>8}")
    for kind in ("png", "jpeg"):
        for pieces in args.fragments:
            sel = [r for r in rows if r["type"] == kind and r["fragments"] == pieces]
            if not sel:
                continue
            print(
                f"{kind:5} {pieces:>2} {len(sel):>5} "
                f"{sum(r['b06']['exact'] for r in sel):>5} "
                f"{sum(r['chain']['exact'] for r in sel):>5} "
                f"{sum(r['b06']['splices'] + r['chain']['splices'] for r in sel):>7} "
                f"{sum(1 for r in sel if r['documented_limit'] and not r['chain']['exact']):>8}"
            )
    unexplained = [
        r for r in rows
        if r["type"] == "png" and r["fragments"] > 2
        and not r["chain"]["exact"] and not r["documented_limit"]
    ]
    print(f"png chain failures not explained by the documented limit: {len(unexplained)}")
    if args.out:
        args.out.parent.mkdir(parents=True, exist_ok=True)
        args.out.write_text(json.dumps({"idat_chunk": args.idat_chunk, "rows": rows}, indent=1))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
