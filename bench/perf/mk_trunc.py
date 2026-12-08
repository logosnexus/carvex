#!/usr/bin/env python3
"""Deterministic synthetic image for the read-amplification guard (H-46/C.7).

K truncated JPEG heads (SOI..SOS, entropy data cut at 50 %) and K truncated
PNG heads (IHDR + part of an IDAT), each followed by random bytes, in a
zero-filled image.  Every candidate fails inside the first 64 KiB buffer
("invalid continuation after SOS" / "invalid chunk type after IDAT") while the
carve window used to grow to --max-size on 8d98a3c.  The fixture is used by
O-SYNTH and by tests/read_amplification.rs; the seed is fixed so its sha256 can
be pinned.

usage: mk_trunc.py OUT.img SIZE_MIB K            (needs Pillow, seed fixed)
"""
import hashlib
import io
import random
import sys

from PIL import Image


def main() -> int:
    if len(sys.argv) != 4:
        print(__doc__.strip(), file=sys.stderr)
        return 2
    out, mib, k = sys.argv[1], int(sys.argv[2]), int(sys.argv[3])
    if mib <= 0 or k <= 0:
        print("SIZE_MIB and K must be positive", file=sys.stderr)
        return 2
    rnd = random.Random(20261207)

    def jpeg() -> bytes:
        im = Image.new("RGB", (160, 120))
        px = im.load()
        for x in range(160):
            for y in range(120):
                px[x, y] = (
                    rnd.randrange(256),
                    rnd.randrange(256),
                    rnd.randrange(256),
                )
        b = io.BytesIO()
        im.save(b, "JPEG", quality=90)
        d = b.getvalue()
        return d[: len(d) // 2]  # cut inside the entropy-coded data

    def png() -> bytes:
        im = Image.new("RGB", (96, 96))
        px = im.load()
        for x in range(96):
            for y in range(96):
                px[x, y] = (
                    rnd.randrange(256),
                    rnd.randrange(256),
                    rnd.randrange(256),
                )
        b = io.BytesIO()
        im.save(b, "PNG")
        d = b.getvalue()
        i = d.index(b"IDAT")
        return d[: i + 4 + 600]  # IHDR + the first 600 bytes of IDAT data

    img = bytearray(mib * 1024 * 1024)
    slot = len(img) // (2 * k)
    if slot < 8192:
        print("image too small for K slots", file=sys.stderr)
        return 2
    for n in range(2 * k):
        head = jpeg() if n % 2 == 0 else png()
        junk_len = min(slot - len(head) - 4096, 200_000)
        if junk_len < 0:
            print("slot smaller than the generated head", file=sys.stderr)
            return 2
        junk = bytes(rnd.randrange(256) for _ in range(junk_len))
        off = n * slot + 4096
        img[off : off + len(head)] = head
        img[off + len(head) : off + len(head) + len(junk)] = junk
    with open(out, "wb") as fh:
        fh.write(img)
    digest = hashlib.sha256(img).hexdigest()
    print(out, "candidates", 2 * k, "size MiB", mib, "sha256", digest)
    return 0


if __name__ == "__main__":
    sys.exit(main())
