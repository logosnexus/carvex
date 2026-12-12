#!/usr/bin/env python3
"""Deterministic stored-chunk E01 fixture for the CI E01 gate (H-59).

usage: mk_e01.py OUT.E01 SIZE_MIB CANDIDATES [RAW_OUT]

Builds the same synthetic image as tests/read_amplification.rs (truncated
JPEG and PNG corpus heads with deterministic xorshift filler) and wraps it in
an uncompressed Expert Witness Format segment.  With RAW_OUT the raw payload
is written too, so a gate can compare the E01 and raw scans byte for byte.
No external image tool and no Pillow are needed: the corpus files are
committed and the filler seed is fixed, so both hashes are reproducible.
"""
import os
import sys
import zlib

CORPUS = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "corpus")
JPEG = os.path.join(CORPUS, "jpeg", "jpeg_01_baseline_640x480.jpg")
PNG = os.path.join(CORPUS, "png", "png_02_rgb_800x600.png")
CHUNK = 32768
SECTOR = 512


def xorshift(state, out):
    for index in range(len(out)):
        state ^= (state << 13) & 0xFFFFFFFFFFFFFFFF
        state ^= state >> 7
        state ^= (state << 17) & 0xFFFFFFFFFFFFFFFF
        state &= 0xFFFFFFFFFFFFFFFF
        out[index] = (state >> 24) & 0xFF
    return state


def truncated_png_head(data):
    at = 8
    while at + 8 <= len(data):
        length = int.from_bytes(data[at : at + 4], "big")
        if data[at + 4 : at + 8] == b"IDAT":
            cut = min(at + 4 + 600, len(data))
            return data[:cut]
        at += 12 + length
    return data[: len(data) // 2]


def raw_fixture(size_mib, candidates):
    with open(JPEG, "rb") as fh:
        jpeg = fh.read()
    with open(PNG, "rb") as fh:
        png = fh.read()
    jpeg = jpeg[: len(jpeg) // 2]
    png = truncated_png_head(png)
    image = bytearray(size_mib * 1024 * 1024)
    slot = len(image) // candidates
    state = 0x2026_1207_0000_0001
    for index in range(candidates):
        head = jpeg if index % 2 == 0 else png
        start = index * slot + 4096
        end = start + len(head)
        if end + 4096 >= len(image):
            break
        image[start:end] = head
        filler_end = min(end + 64 * 1024, start + slot)
        filler = bytearray(filler_end - end)
        state = xorshift(state, filler)
        image[end:filler_end] = filler
    return bytes(image)


def le32(buf, offset, value):
    buf[offset : offset + 4] = value.to_bytes(4, "little")


def le64(buf, offset, value):
    buf[offset : offset + 8] = value.to_bytes(8, "little")


def descriptor(out, name):
    pos = len(out)
    desc = bytearray(76)
    desc[: len(name)] = name.encode("ascii")
    out.extend(desc)
    return pos


def patch(out, pos, next_offset, size):
    out[pos + 16 : pos + 24] = next_offset.to_bytes(8, "little")
    out[pos + 24 : pos + 32] = size.to_bytes(8, "little")


def build_e01(payload):
    if len(payload) % SECTOR:
        raise SystemExit("payload must be sector aligned")
    out = bytearray(b"EVF\x09\x0d\x0a\xff\x00\x01\x00\x00\x00\x00")
    volume_desc = descriptor(out, "volume")
    volume = bytearray(1052)
    le32(volume, 8, CHUNK // SECTOR)
    le32(volume, 12, SECTOR)
    le64(volume, 16, len(payload) // SECTOR)
    out.extend(volume)
    sectors_desc = descriptor(out, "sectors")
    patch(out, volume_desc, sectors_desc, 76 + len(volume))
    sectors_data = len(out)
    offsets = []
    for at in range(0, len(payload), CHUNK):
        chunk = payload[at : at + CHUNK]
        offsets.append(len(out))
        out.extend(chunk)
        out.extend((zlib.adler32(chunk) & 0xFFFFFFFF).to_bytes(4, "little"))
    sectors_end = len(out)
    patch(out, sectors_desc, sectors_end, 76 + (sectors_end - sectors_data))

    table_desc = descriptor(out, "table")
    table_data = len(out)
    out.extend(len(offsets).to_bytes(4, "little"))
    out.extend(b"\0" * 20)
    for offset in offsets:
        out.extend(offset.to_bytes(4, "little"))
    out.extend(b"\0" * 4)
    table_end = len(out)
    patch(out, table_desc, table_end, 76 + (table_end - table_data))

    done_desc = descriptor(out, "done")
    patch(out, done_desc, done_desc, 0)
    return bytes(out)


def main():
    if len(sys.argv) not in (4, 5):
        print(__doc__.strip(), file=sys.stderr)
        return 2
    out_path, size_mib, candidates = sys.argv[1], int(sys.argv[2]), int(sys.argv[3])
    raw_path = sys.argv[4] if len(sys.argv) == 5 else None
    if size_mib <= 0 or candidates <= 0:
        print("SIZE_MIB and CANDIDATES must be positive", file=sys.stderr)
        return 2
    payload = raw_fixture(size_mib, candidates)
    if raw_path is not None:
        with open(raw_path, "wb") as fh:
            fh.write(payload)
    container = build_e01(payload)
    with open(out_path, "wb") as fh:
        fh.write(container)
    return 0


if __name__ == "__main__":
    sys.exit(main())
