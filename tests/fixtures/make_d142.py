#!/usr/bin/env python3
"""Provenance of the D-142 fixtures (PPTX, ZIP, MP4, RAR).

Usage: python3 make_d142.py OUT_DIR

The committed files were made with this script. It needs python-pptx for the
presentation, ffmpeg built with libx264, libx265 and the native AAC encoder
for the videos, and only the standard library for ZIP and RAR. ffmpeg output
is not byte-reproducible across versions; the tests depend on the structure
described here, not on exact bytes.

- d142_pptx.pptx: python-pptx 1.0 default template, one slide.
- d142_deflate.zip: deflate entries, a directory entry, sizes in the local
  headers.
- d142_bzip2.zip: bzip2 entries (method 12), which Lazare does not decode.
- d142_h264.mp4: H.264 video and AAC audio, moov before mdat (faststart).
- d142_h265.mp4: H.265 video only, moov after mdat.
- d142_rar4.rar / d142_rar5.rar: RAR 4 and RAR 5 archives of stored files,
  written here byte by byte (no RAR tool is needed).
- d142_rar5_packed.rar: the RAR 5 archive with its first file marked as
  compressed (method 3). The data is not really compressed; it stands in for
  an archive Lazare cannot decompress.
"""
import os, random, struct, subprocess, sys, zipfile, zlib


def crc(data):
    return zlib.crc32(data) & 0xFFFFFFFF


def text(rng, lines):
    words = ["lazare", "carve", "sector", "cluster", "header", "footer", "volume", "entry"]
    return "".join(" ".join(rng.choice(words) for _ in range(9)) + "\n" for _ in range(lines)).encode()


def rar4(files):
    out = bytearray(b"Rar!\x1a\x07\x00")
    main = struct.pack("<BHH", 0x73, 0x0000, 13) + bytes(6)
    out += struct.pack("<H", crc(main) & 0xFFFF) + main
    for name, data in files:
        name = name.encode()
        body = struct.pack("<IIBIIBBHI", len(data), len(data), 3, crc(data), 0x5A8F_6000, 29, 0x30,
                           len(name), 0o100644 << 16) + name
        head = struct.pack("<BHH", 0x74, 0x8000, 7 + len(body)) + body
        out += struct.pack("<H", crc(head) & 0xFFFF) + head + data
    end = struct.pack("<BHH", 0x7B, 0x4000, 7)
    out += struct.pack("<H", crc(end) & 0xFFFF) + end
    return bytes(out)


def vint(n):
    out = bytearray()
    while True:
        byte = n & 0x7F
        n >>= 7
        out.append(byte | (0x80 if n else 0))
        if not n:
            return bytes(out)


def rar5_block(body):
    size = vint(len(body))
    return struct.pack("<I", crc(size + body)) + size + body


def rar5(files, packed_first=False):
    out = bytearray(b"Rar!\x1a\x07\x01\x00")
    out += rar5_block(vint(1) + vint(0) + vint(0))
    for i, (name, data) in enumerate(files):
        name = name.encode()
        method = 3 if packed_first and i == 0 else 0
        fields = (vint(0x04) + vint(len(data)) + vint(0x20) + struct.pack("<I", crc(data))
                  + vint(method << 7) + vint(1) + vint(len(name)) + name)
        out += rar5_block(vint(2) + vint(0x02) + vint(len(data)) + fields) + data
    out += rar5_block(vint(5) + vint(0) + vint(0))
    return bytes(out)


def ffmpeg(*args):
    subprocess.run(["ffmpeg", "-hide_banner", "-loglevel", "error", "-y", *args], check=True)


def main():
    out = sys.argv[1]
    os.makedirs(out, exist_ok=True)
    rng = random.Random(142)
    noise = bytes(rng.getrandbits(8) for _ in range(3000))

    from pptx import Presentation
    deck = Presentation()
    slide = deck.slides.add_slide(deck.slide_layouts[1])
    slide.shapes.title.text = "Lazare D-142"
    slide.placeholders[1].text = "PPTX carving fixture"
    deck.save(os.path.join(out, "d142_pptx.pptx"))

    with zipfile.ZipFile(os.path.join(out, "d142_deflate.zip"), "w", zipfile.ZIP_DEFLATED) as z:
        z.writestr("notes/readme.txt", text(rng, 60))
        z.writestr("data/noise.bin", noise)
        z.writestr("data/empty/", b"")
    with zipfile.ZipFile(os.path.join(out, "d142_bzip2.zip"), "w", zipfile.ZIP_BZIP2) as z:
        z.writestr("a.txt", text(rng, 40))
        z.writestr("b.bin", noise[:1000])

    src = ["-f", "lavfi", "-i", "testsrc=size=160x120:rate=10"]
    ffmpeg(*src, "-f", "lavfi", "-i", "sine=frequency=440:sample_rate=8000", "-t", "1",
           "-c:v", "libx264", "-preset", "ultrafast", "-c:a", "aac", "-b:a", "16k",
           "-movflags", "+faststart", os.path.join(out, "d142_h264.mp4"))
    ffmpeg(*src, "-t", "1", "-c:v", "libx265", "-preset", "ultrafast",
           "-x265-params", "log-level=error", os.path.join(out, "d142_h265.mp4"))

    files = [("docs/a.txt", text(rng, 30)), ("docs/b.bin", noise[:1500]), ("c.txt", text(rng, 10))]
    with open(os.path.join(out, "d142_rar4.rar"), "wb") as f:
        f.write(rar4(files))
    with open(os.path.join(out, "d142_rar5.rar"), "wb") as f:
        f.write(rar5(files))
    with open(os.path.join(out, "d142_rar5_packed.rar"), "wb") as f:
        f.write(rar5(files, packed_first=True))


if __name__ == "__main__":
    main()
