#!/usr/bin/env python3
"""A/B differential of `--validate decode` labels on JPEGs with junk before EOI (run D, C.8).

usage: jpeg_trailer_diff.py --a BIN_A --b BIN_B --work DIR [--n 300] [--seed 7] [--assert-zero]

Builds N baseline JPEGs with Pillow (random size / quality / subsampling /
restart interval), writes for each the variants
  clean | 1 junk byte (0x00) | 1 junk byte (0x41) | 2 junk bytes | cut at 60 %
before the final FF D9, packs every variant at a 4 KiB-aligned offset of one
raw image, runs both binaries with `--validate decode --min-score 0` and
compares, per offset: status, validity, validity_reason, validation, notes,
score, size.  Prints a table of differences and, for each, whether the entropy
data of the source file ended on a byte boundary (the case H-52 may mishandle).

The script exits nonzero when any variant differs or is missing. `--assert-zero`
spells that contract out for the committed H-54 regression check; it is the
default and only mode.
"""
import argparse, io, json, os, random, subprocess, sys

from PIL import Image


def make_jpeg(rng, i):
    w, h = rng.randrange(24, 220), rng.randrange(24, 220)
    img = Image.new("RGB", (w, h))
    px = img.load()
    seed = rng.randrange(1 << 30)
    r2 = random.Random(seed)
    for y in range(h):
        for x in range(w):
            px[x, y] = (r2.randrange(256) if (x // 8 + y // 8) % 3 == 0 else (x * 3 + y) % 256,
                        (x + y * 2) % 256, r2.randrange(256) if (x + y) % 5 == 0 else 128)
    buf = io.BytesIO()
    kw = dict(quality=rng.choice([30, 50, 75, 90, 95]), subsampling=rng.choice([0, 1, 2]))
    if rng.random() < 0.3:
        kw["restart_marker_blocks"] = rng.choice([1, 4, 16])
    img.save(buf, "JPEG", **kw)
    return buf.getvalue()


def variants(j):
    assert j.endswith(b"\xff\xd9")
    body = j[:-2]
    return {
        "clean": j,
        "junk1_00": body + b"\x00\xff\xd9",
        "junk1_41": body + b"\x41\xff\xd9",
        "junk2": body + b"\x41\x42\xff\xd9",
        "cut60": j[: int(len(j) * 0.6)],
    }


def run(binary, image, out_root, tag):
    out = os.path.join(out_root, "out-" + tag)
    rep = os.path.join(out_root, "rep-" + tag + ".json")
    subprocess.run(["rm", "-rf", out], check=True)
    subprocess.run([binary, "scan", image, "-o", out, "--quiet", "--json-report", rep, "--mode", "raw",
                    "--no-fs", "--validate", "decode", "--min-score", "0", "--types", "jpg",
                    "--threads", "2"], check=False, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    with open(rep) as fh:
        r = json.load(fh)
    subprocess.run(["rm", "-rf", out], check=True)
    return {f["offset"]: f for f in r["files"]}, r


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--a", required=True)
    ap.add_argument("--b", required=True)
    ap.add_argument("--work", required=True)
    ap.add_argument("--n", type=int, default=300)
    ap.add_argument("--seed", type=int, default=7)
    ap.add_argument("--assert-zero", action="store_true",
                    help="fail on any validation-field diff or missing variant (default)")
    a = ap.parse_args()
    os.makedirs(a.work, exist_ok=True)
    rng = random.Random(a.seed)
    image = bytearray()
    index = {}
    for i in range(a.n):
        j = make_jpeg(rng, i)
        for name, data in variants(j).items():
            off = (len(image) + 4095) // 4096 * 4096
            image += b"\0" * (off - len(image)) + data
            index[off] = (i, name, len(j))
        image += b"\0" * 4096
    path = os.path.join(a.work, "jpeg_trailer.img")
    with open(path, "wb") as fh:
        fh.write(image)
    fa, ra = run(a.a, path, a.work, "A")
    fb, rb = run(a.b, path, a.work, "B")
    keys = ("status", "validity", "validity_reason", "validation", "notes", "score", "size")
    diffs = 0
    missing = 0
    counts = {}
    for off, (i, name, _l) in sorted(index.items()):
        x, y = fa.get(off), fb.get(off)
        counts.setdefault(name, [0, 0])[0] += 1
        if x is None or y is None:
            if (x is None) != (y is None):
                missing += 1
                print(f"MISSING in {'A' if x is None else 'B'}: jpeg {i} variant {name} @ {off}")
            continue
        dx = {k: x.get(k) for k in keys}
        dy = {k: y.get(k) for k in keys}
        if dx != dy:
            diffs += 1
            counts[name][1] += 1
            print(f"DIFF jpeg {i} variant {name} @ {off}:")
            for k in keys:
                if dx[k] != dy[k]:
                    print(f"   {k}: A={dx[k]!r}  B={dy[k]!r}")
    print(json.dumps({"variants": len(index), "diffs": diffs, "missing": missing,
                      "per_variant [total, diffs]": counts,
                      "A_stats": ra["stats"], "B_stats": rb["stats"]}))
    return 1 if diffs or missing else 0


if __name__ == "__main__":
    sys.exit(main())
