#!/usr/bin/env python3
"""Write synthetic NTFS images for the D-153 `--metadata-history` evaluation.

Each image holds fragmented PNG and ZIP files, some live and some deleted, a
`$LogFile` with the `$MFT` operations of their lives, a `$UsnJrnl:$J` with
their create and delete events and, for some scenarios, a Volume Shadow Copy
store taken before the deletions. The deleted files' `$MFT` records are
reused by new files, which is the case a plain `$MFT` scan cannot see.

The images are built from Lazare's own reading of the formats (ntfs-3g's
`logfile.h`/`playlog.c`, libyal's NTFS and VSS notes). They test that the
code does what that reading says, not that the reading matches Windows: a
Windows-made image is the test for that.

Usage:
    python3 scripts/ntfs_history_fixture.py --scenario s1 --out DIR [--seed N]

Writes DIR/<scenario>.img and DIR/<scenario>.json (the ground truth).
"""
from __future__ import annotations

import argparse
import hashlib
import io
import json
import random
import struct
import sys
import zipfile
import zlib
from dataclasses import dataclass, field
from pathlib import Path

SECTOR = 512
CLUSTER = 4096
RECORD = 1024
SPC = CLUSTER // SECTOR
LOG_PAGE = 4096
VSS_BLOCK = 0x4000
VSS_ID = bytes.fromhex("6b87083876c1484eb7ae04046e6cc752")

# Layout (clusters).
MFT_LCN = 16
MFT_RECORDS = 1024
MFT_CLUSTERS = MFT_RECORDS * RECORD // CLUSTER
MFTMIRR_LCN = MFT_LCN + MFT_CLUSTERS + 2
LOG_LCN = MFTMIRR_LCN + 4
LOG_CLUSTERS = 512  # 2 MiB
BITMAP_LCN = LOG_LCN + LOG_CLUSTERS + 4
USN_LCN = BITMAP_LCN + 16
USN_CLUSTERS = 64
USN_SPARSE_CLUSTERS = 256
DATA_LCN = USN_LCN + USN_CLUSTERS + 16

# $LogFile operation codes (ntfs-3g logfile.h).
NOOP = 0
INIT_FILE_RECORD = 2
DEALLOC_FILE_RECORD = 3
CREATE_ATTRIBUTE = 5
DELETE_ATTRIBUTE = 6
UPDATE_RESIDENT = 7
UPDATE_MAPPING_PAIRS = 9
SET_NEW_ATTRIBUTE_SIZES = 11
SET_BITS = 21
CLEAR_BITS = 22
MFT_TARGET = 0x18
BITMAP_TARGET = 0x28

USN_CREATE = 0x100
USN_DELETE = 0x200
USN_CLOSE = 0x80000000

FILETIME_BASE = 133_500_000_000_000_000  # late 2023


def u16(v: int) -> bytes:
    return struct.pack("<H", v)


def u32(v: int) -> bytes:
    return struct.pack("<I", v)


def u64(v: int) -> bytes:
    return struct.pack("<Q", v)


def pad8(b: bytes) -> bytes:
    return b + b"\0" * (-len(b) % 8)


# ---------------------------------------------------------------- payloads


def png_bytes(rng: random.Random, size: int) -> bytes:
    width = 128
    row = width * 3 + 1
    height = max(8, size // row)
    raw = bytearray()
    for _ in range(height):
        raw.append(0)
        raw.extend(rng.randbytes(width * 3))
    def chunk(kind: bytes, data: bytes) -> bytes:
        return u32be(len(data)) + kind + data + u32be(zlib.crc32(kind + data))
    ihdr = struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0)
    return (
        b"\x89PNG\r\n\x1a\n"
        + chunk(b"IHDR", ihdr)
        + chunk(b"IDAT", zlib.compress(bytes(raw), 1))
        + chunk(b"IEND", b"")
    )


def u32be(v: int) -> bytes:
    return struct.pack(">I", v)


def jpeg_bytes(rng: random.Random, size: int) -> bytes:
    from PIL import Image  # only needed when the fixture is built

    side = max(32, int((size / 1.2) ** 0.5))
    img = Image.frombytes("RGB", (side, side // 2), rng.randbytes(side * (side // 2) * 3))
    buf = io.BytesIO()
    img.save(buf, "JPEG", quality=92)
    return buf.getvalue()


def zip_bytes(rng: random.Random, size: int) -> bytes:
    buf = io.BytesIO()
    with zipfile.ZipFile(buf, "w", zipfile.ZIP_STORED) as z:
        parts = rng.randint(1, 3)
        for i in range(parts):
            info = zipfile.ZipInfo(f"part{i}.bin", date_time=(2024, 1, 1, 0, 0, 0))
            z.writestr(info, rng.randbytes(max(1, size // parts)))
    return buf.getvalue()


OOXML = {
    "docx": ("word/document.xml",
             "application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml",
             b'<?xml version="1.0" encoding="UTF-8"?><w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p/></w:body></w:document>'),
    "xlsx": ("xl/workbook.xml",
             "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml",
             b'<?xml version="1.0" encoding="UTF-8"?><workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheets/></workbook>'),
    "pptx": ("ppt/presentation.xml",
             "application/vnd.openxmlformats-officedocument.presentationml.presentation.main+xml",
             b'<?xml version="1.0" encoding="UTF-8"?><p:presentation xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main"/>'),
}


def ooxml_bytes(rng: random.Random, kind: str, size: int) -> bytes:
    """A minimal Office package padded to about `size` with an incompressible
    media part, so it spans several clusters."""
    main, ctype, body = OOXML[kind]
    folder = main.split("/")[0]
    types = (
        '<?xml version="1.0" encoding="UTF-8"?>'
        '<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">'
        '<Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>'
        '<Default Extension="xml" ContentType="application/xml"/>'
        '<Default Extension="bin" ContentType="application/octet-stream"/>'
        f'<Override PartName="/{main}" ContentType="{ctype}"/></Types>'
    ).encode()
    rels = (
        '<?xml version="1.0" encoding="UTF-8"?>'
        '<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">'
        '<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" '
        f'Target="{main}"/></Relationships>'
    ).encode()
    buf = io.BytesIO()
    stamp = (2024, 1, 1, 0, 0, 0)
    with zipfile.ZipFile(buf, "w", zipfile.ZIP_DEFLATED) as z:
        for name, data in (("[Content_Types].xml", types), ("_rels/.rels", rels), (main, body)):
            z.writestr(zipfile.ZipInfo(name, date_time=stamp), data, compress_type=zipfile.ZIP_DEFLATED)
        z.writestr(zipfile.ZipInfo(f"{folder}/media/blob.bin", date_time=stamp), rng.randbytes(size),
                   compress_type=zipfile.ZIP_STORED)
    return buf.getvalue()


def file_bytes(rng: random.Random, kind: str, size: int) -> bytes:
    if kind == "png":
        return png_bytes(rng, size)
    if kind == "jpg":
        return jpeg_bytes(rng, size)
    if kind == "zip":
        return zip_bytes(rng, size)
    return ooxml_bytes(rng, kind, size)


# --------------------------------------------------------------- structures


def runlist(runs: list[tuple[int | None, int]]) -> bytes:
    """Mapping pairs for (lcn or None for sparse, clusters) runs."""
    out = bytearray()
    prev = 0
    for lcn, length in runs:
        ln = max(1, (length.bit_length() + 7) // 8)
        if lcn is None:
            out.append(ln)
            out += length.to_bytes(ln, "little")
            continue
        delta = lcn - prev
        prev = lcn
        on = 1
        while not (-(1 << (8 * on - 1)) <= delta < (1 << (8 * on - 1))):
            on += 1
        out.append((on << 4) | ln)
        out += length.to_bytes(ln, "little")
        out += delta.to_bytes(on, "little", signed=True)
    out.append(0)
    return pad8(bytes(out))


def resident_attr(kind: int, value: bytes, attr_id: int, name: str = "") -> bytes:
    name_b = name.encode("utf-16-le")
    value_off = (0x18 + len(name_b) + 7) // 8 * 8
    head = bytearray(value_off)
    struct.pack_into("<IIBBHHH", head, 0, kind, 0, 0, len(name), 0x18, 0, attr_id)
    struct.pack_into("<IH", head, 0x10, len(value), value_off)
    head[0x18 : 0x18 + len(name_b)] = name_b
    attr = pad8(bytes(head) + value)
    return attr[:4] + u32(len(attr)) + attr[8:]


def nonresident_attr(
    kind: int, runs: list[tuple[int | None, int]], size: int, attr_id: int, name: str = ""
) -> bytes:
    name_b = name.encode("utf-16-le")
    pairs_off = (0x40 + len(name_b) + 7) // 8 * 8
    clusters = sum(r[1] for r in runs)
    head = bytearray(pairs_off)
    struct.pack_into("<IIBBHHH", head, 0, kind, 0, 1, len(name), 0x40, 0, attr_id)
    struct.pack_into("<QQHH", head, 0x10, 0, max(clusters, 1) - 1, pairs_off, 0)
    struct.pack_into("<QQQ", head, 0x28, clusters * CLUSTER, size, size)
    head[0x40 : 0x40 + len(name_b)] = name_b
    attr = bytes(head) + runlist(runs)
    return attr[:4] + u32(len(attr)) + attr[8:]


def std_info(time: int) -> bytes:
    return resident_attr(0x10, struct.pack("<QQQQI", time, time, time, time, 0x20) + bytes(0x24), 0)


def file_name(parent: int, parent_seq: int, name: str, time: int, size: int) -> bytes:
    n = name.encode("utf-16-le")
    value = struct.pack(
        "<QQQQQQQIIBB",
        parent | (parent_seq << 48),
        time,
        time,
        time,
        time,
        size + (-size % CLUSTER),
        size,
        0x20,
        0,
        len(name),
        1,
    ) + n
    return resident_attr(0x30, value, 1)


@dataclass
class Record:
    number: int
    seq: int
    flags: int  # 1 in use, 2 directory
    attrs: list[bytes]
    base: int = 0

    def memory(self) -> bytes:
        """The record as NTFS holds it in memory (and logs it): no fixups."""
        rec = bytearray(RECORD)
        rec[0:4] = b"FILE"
        struct.pack_into("<HH", rec, 4, 0x30, RECORD // SECTOR + 1)
        struct.pack_into("<HHHH", rec, 0x10, self.seq, 1, 0x38, self.flags)
        struct.pack_into("<IQ", rec, 0x1C, RECORD, self.base)
        struct.pack_into("<HHI", rec, 0x28, len(self.attrs) + 1, 0, self.number)
        pos = 0x38
        for a in self.attrs:
            rec[pos : pos + len(a)] = a
            pos += len(a)
        rec[pos : pos + 8] = b"\xff\xff\xff\xff\0\0\0\0"
        struct.pack_into("<I", rec, 0x18, pos + 8)
        assert pos + 8 <= RECORD
        return bytes(rec)


def protect(block: bytes, usa_off: int, usn: int = 1) -> bytes:
    """Apply 512-byte multi-sector protection."""
    b = bytearray(block)
    sectors = len(b) // SECTOR
    struct.pack_into("<HH", b, 4, usa_off, sectors + 1)
    struct.pack_into("<H", b, usa_off, usn)
    for i in range(sectors):
        end = (i + 1) * SECTOR
        b[usa_off + 2 + 2 * i : usa_off + 4 + 2 * i] = b[end - 2 : end]
        struct.pack_into("<H", b, end - 2, usn)
    return bytes(b)


# --------------------------------------------------------------- $LogFile


@dataclass
class LogOp:
    redo_op: int
    undo_op: int
    redo: bytes
    undo: bytes
    record: int | None  # $MFT record, or None for a $Bitmap op
    record_offset: int = 0
    attribute_offset: int = 0
    file: str | None = None  # which file's life this op belongs to


def log_record(lsn: int, op: LogOp) -> bytes:
    redo_at = 0x28
    undo_at = redo_at + len(pad8(op.redo))
    client = bytearray(0x28)
    if op.record is None:
        target, vcn, index, lcn = BITMAP_TARGET, 0, 0, BITMAP_LCN
    else:
        byte = op.record * RECORD
        target, vcn, index = MFT_TARGET, byte // CLUSTER, (byte % CLUSTER) // SECTOR
        lcn = MFT_LCN + vcn
    struct.pack_into(
        "<HHHHHHHHHHHHQQ",
        client,
        0,
        op.redo_op,
        op.undo_op,
        redo_at,
        len(op.redo),
        undo_at,
        len(op.undo),
        target,
        1,
        op.record_offset,
        op.attribute_offset,
        index,
        0,
        vcn,
        lcn,
    )
    body = bytes(client) + pad8(op.redo) + pad8(op.undo)
    head = bytearray(0x30)
    struct.pack_into("<QQQIIII", head, 0, lsn, 0, 0, len(body), 0, 1, 1)
    return bytes(head) + body


def restart_page() -> bytes:
    page = bytearray(LOG_PAGE)
    page[0:4] = b"RSTR"
    struct.pack_into("<IH", page, 0x14, LOG_PAGE, 0x30)
    struct.pack_into("<H", page, 0x30 + 0x26, 0x40)
    return protect(bytes(page), 0x1E)


def build_logfile(ops: list[LogOp], size: int, first_lsn: int = 0x1000) -> bytes:
    """Pack the ops into record pages in order; the log keeps only what fits."""
    per_page = LOG_PAGE - 0x40
    pages_avail = size // LOG_PAGE - 2
    records = []
    lsn = first_lsn
    for op in ops:
        rec = log_record(lsn, op)
        records.append((lsn, rec))
        lsn += len(rec) // 8 + 1
    # Keep the newest records that fit (the circular log has overwritten the rest).
    placed: list[tuple[int, int, bytes]] = []
    while True:
        pos = 0
        placed = []
        for lsn_, rec in records:
            if per_page - pos % per_page < 0x60:
                pos = (pos // per_page + 1) * per_page
            placed.append((pos, lsn_, rec))
            pos = (pos + len(rec) + 7) // 8 * 8
        if pos // per_page + 1 <= pages_avail:
            break
        records = records[max(1, len(records) // 20) :]
    pages = pos // per_page + 1
    stream = bytearray(pages * per_page)
    for at, _, rec in placed:
        stream[at : at + len(rec)] = rec
    out = bytearray(restart_page() + restart_page())
    for p in range(pages):
        lo, hi = p * per_page, (p + 1) * per_page
        page = bytearray(LOG_PAGE)
        page[0:4] = b"RCRD"
        touching = [l for at, l, r in placed if at < hi and at + len(r) > lo]
        starts = [at - lo + 0x40 for at, _, _ in placed if lo <= at < hi]
        struct.pack_into("<Q", page, 8, max(touching, default=0))
        struct.pack_into("<H", page, 0x18, max(starts, default=0))
        page[0x40:] = stream[lo:hi]
        out += protect(bytes(page), 0x28)
    out += b"\xff" * (size - len(out))
    kept = {l for _, l, _ in placed}
    return bytes(out), kept, records


# --------------------------------------------------------------- $UsnJrnl


def usn_record(usn: int, record: int, seq: int, parent: int, time: int, reason: int, name: str) -> bytes:
    n = name.encode("utf-16-le")
    length = (0x3C + len(n) + 7) // 8 * 8
    rec = bytearray(length)
    struct.pack_into(
        "<IHHQQQQIIIIHH",
        rec,
        0,
        length,
        2,
        0,
        record | (seq << 48),
        parent | (5 << 48),
        usn,
        time,
        reason,
        0,
        0,
        0x20,
        len(n),
        0x3C,
    )
    rec[0x3C : 0x3C + len(n)] = n
    return bytes(rec)


# --------------------------------------------------------------- volume


@dataclass
class File:
    name: str
    data: bytes
    record: int
    seq: int
    runs: list[tuple[int, int]]
    created: int
    state: str = "live"  # live | deleted
    reused: bool = False
    overwritten: bool = False
    log: str = "full"  # full | delete_only | none
    in_vss: bool = False
    truncated: bool = False

    @property
    def clusters(self) -> int:
        return sum(r[1] for r in self.runs)


class Volume:
    def __init__(self, clusters: int, rng: random.Random):
        self.clusters = clusters
        self.rng = rng
        self.data = bytearray(clusters * CLUSTER)
        self.used = bytearray(clusters)  # 1 per cluster
        for c in range(DATA_LCN):
            self.used[c] = 1
        self.reserved_end = clusters  # VSS store area may lower this
        self.records: dict[int, Record] = {}
        self.ops: list[LogOp] = []
        self.usn: list[bytes] = []
        self.usn_pos = 0
        self.time = FILETIME_BASE

    def tick(self) -> int:
        self.time += 10_000_000
        return self.time

    def allocate(self, count: int, pieces: int) -> list[tuple[int, int]]:
        """`count` clusters in `pieces` fragments, scattered and out of order."""
        sizes = [count // pieces] * pieces
        for i in range(count % pieces):
            sizes[i] += 1
        runs = []
        for size in sizes:
            for _ in range(10_000):
                start = self.rng.randrange(DATA_LCN, self.reserved_end - size - 1)
                lo, hi = start - 1, start + size + 1
                if all(self.used[c] == 0 for c in range(lo, hi)):
                    for c in range(start, start + size):
                        self.used[c] = 1
                    runs.append((start, size))
                    break
            else:
                raise SystemExit("volume too full")
        return runs

    def write(self, runs: list[tuple[int, int]], data: bytes) -> None:
        pos = 0
        for lcn, n in runs:
            chunk = data[pos : pos + n * CLUSTER]
            self.data[lcn * CLUSTER : lcn * CLUSTER + len(chunk)] = chunk
            pos += n * CLUSTER

    def file_record(self, f: File) -> Record:
        return Record(
            f.record,
            f.seq,
            1,
            [
                std_info(f.created),
                file_name(5, 5, f.name, f.created, len(f.data)),
                nonresident_attr(0x80, f.runs, len(f.data), 2),
            ],
        )

    def journal(self, f: File, reason: int) -> None:
        rec = usn_record(self.usn_pos + 0x1000, f.record, f.seq, 5, self.tick(), reason, f.name)
        if (self.usn_pos % 4096) + len(rec) > 4096:
            self.usn.append(b"\0" * (-self.usn_pos % 4096))
            self.usn_pos += -self.usn_pos % 4096
        self.usn.append(rec)
        self.usn_pos += len(rec)

    def create(self, f: File) -> None:
        """Log a file's creation the way the replay models it: a record with
        a resident `$DATA`, replaced by a non-resident one that grows one
        fragment at a time."""
        self.write(f.runs, f.data)
        final = self.file_record(f)
        first = Record(
            f.record,
            f.seq,
            1,
            [std_info(f.created), file_name(5, 5, f.name, f.created, 0), resident_attr(0x80, b"", 2)],
        )
        mem = first.memory()
        self.ops.append(LogOp(INIT_FILE_RECORD, NOOP, mem, b"", f.record, file=f.name))
        data_at = 0x38 + len(first.attrs[0]) + len(first.attrs[1])
        self.ops.append(
            LogOp(DELETE_ATTRIBUTE, CREATE_ATTRIBUTE, b"", first.attrs[2], f.record, data_at, 0, f.name)
        )
        grown = [f.runs[0]]
        attr = nonresident_attr(0x80, grown, min(len(f.data), f.runs[0][1] * CLUSTER), 2)
        self.ops.append(LogOp(CREATE_ATTRIBUTE, DELETE_ATTRIBUTE, attr, b"", f.record, data_at, 0, f.name))
        for i in range(1, len(f.runs)):
            old = runlist(grown)
            grown = f.runs[: i + 1]
            new = runlist(grown)
            self.ops.append(
                LogOp(UPDATE_MAPPING_PAIRS, UPDATE_MAPPING_PAIRS, new, old, f.record, data_at, 0x40, f.name)
            )
            self.ops.append(LogOp(SET_BITS, CLEAR_BITS, u32(f.runs[i][0]) + u32(f.runs[i][1]), b"", None))
        sizes = struct.pack("<QQQ", f.clusters * CLUSTER, len(f.data), len(f.data))
        old_sizes = attr[0x28:0x40]
        self.ops.append(
            LogOp(SET_NEW_ATTRIBUTE_SIZES, SET_NEW_ATTRIBUTE_SIZES, sizes, old_sizes, f.record, data_at, 0, f.name)
        )
        assert final.memory()[: data_at] [:4] == b"FILE"
        self.records[f.record] = final
        self.journal(f, USN_CREATE)
        self.journal(f, USN_CREATE | USN_CLOSE)

    def delete(self, f: File, truncate: bool = False) -> None:
        """Delete the way Windows does (as modelled): free the clusters, then
        free the record, logging its whole image as the undo data. With
        `truncate`, the file is first cut to nothing (as a program does when
        it empties a file before deleting it), so the freed record and its
        logged image no longer hold the runlist."""
        rec = self.records[f.record]
        data_at = 0x38 + len(rec.attrs[0]) + len(rec.attrs[1])
        attrs = rec.attrs
        if truncate:
            old_attr = rec.attrs[2]
            sizes0 = struct.pack("<QQQ", 0, 0, 0)
            self.ops.append(
                LogOp(SET_NEW_ATTRIBUTE_SIZES, SET_NEW_ATTRIBUTE_SIZES, sizes0, old_attr[0x28:0x40], f.record, data_at, 0, f.name)
            )
            self.ops.append(
                LogOp(UPDATE_MAPPING_PAIRS, UPDATE_MAPPING_PAIRS, runlist([]), runlist(f.runs), f.record, data_at, 0x40, f.name)
            )
            attrs = [rec.attrs[0], rec.attrs[1], nonresident_attr(0x80, [], 0, 2)]
        for lcn, n in f.runs:
            self.ops.append(LogOp(CLEAR_BITS, SET_BITS, u32(lcn) + u32(n), b"", None))
            for c in range(lcn, lcn + n):
                self.used[c] = 0
        image = Record(rec.number, rec.seq, 1, attrs)
        self.ops.append(LogOp(DEALLOC_FILE_RECORD, INIT_FILE_RECORD, b"", image.memory(), f.record, file=f.name))
        self.records[f.record] = Record(rec.number, rec.seq + 1, 0, attrs)
        f.state = "deleted"
        f.truncated = truncate
        self.journal(f, USN_DELETE | USN_CLOSE)

    # ------------------------------------------------------------ images

    def system_records(self, log_size: int, usn_size: int) -> None:
        self.records[0] = Record(0, 1, 1, [std_info(self.time), nonresident_attr(0x80, [(MFT_LCN, MFT_CLUSTERS)], MFT_RECORDS * RECORD, 2)])
        self.records[1] = Record(1, 1, 1, [std_info(self.time), nonresident_attr(0x80, [(MFTMIRR_LCN, 1)], CLUSTER, 2)])
        self.records[2] = Record(2, 2, 1, [std_info(self.time), nonresident_attr(0x80, [(LOG_LCN, LOG_CLUSTERS)], log_size, 2)])
        self.records[3] = Record(3, 3, 1, [std_info(self.time), resident_attr(0x60, "SYNTH".encode("utf-16-le"), 2)])
        self.records[5] = Record(5, 5, 3, [std_info(self.time)])
        bitmap_bytes = (self.clusters + 7) // 8
        self.records[6] = Record(6, 6, 1, [std_info(self.time), nonresident_attr(0x80, [(BITMAP_LCN, (bitmap_bytes + CLUSTER - 1) // CLUSTER)], bitmap_bytes, 2)])
        # $Extend with an index root naming $UsnJrnl (record 30).
        entry_key = file_name(11, 11, "$UsnJrnl", self.time, 0)
        key = entry_key[0x18 : 0x18 + struct.unpack_from("<I", entry_key, 0x10)[0]]
        entry = bytearray(0x10) + pad8(key)
        struct.pack_into("<QHHI", entry, 0, 30 | (30 << 48), len(entry), len(key), 0)
        last = bytearray(0x10)
        struct.pack_into("<QHHI", last, 0, 0, 0x10, 0, 2)
        entries = bytes(entry) + bytes(last)
        root = bytearray(0x20)
        struct.pack_into("<IIII", root, 0, 0x30, 1, 4096, 1)
        struct.pack_into("<IIII", root, 0x10, 0x10, 0x10 + len(entries), 0x10 + len(entries), 0)
        self.records[11] = Record(11, 11, 3, [std_info(self.time), resident_attr(0x90, bytes(root) + entries, 3, "$I30")])
        self.records[30] = Record(30, 30, 1, [
            std_info(self.time),
            file_name(11, 11, "$UsnJrnl", self.time, 0),
            nonresident_attr(0x80, [(None, USN_SPARSE_CLUSTERS), (USN_LCN, USN_CLUSTERS)], usn_size, 2, "$J"),
        ])

    def render(self, log_ops: list[LogOp] | None = None):
        """The volume bytes; returns (bytes, kept log LSNs, log records)."""
        img = bytearray(self.data)
        # $LogFile.
        log_size = LOG_CLUSTERS * CLUSTER
        log, kept, recs = build_logfile(self.ops if log_ops is None else log_ops, log_size)
        img[LOG_LCN * CLUSTER : LOG_LCN * CLUSTER + log_size] = log
        # $UsnJrnl:$J.
        journal = b"".join(self.usn)
        assert len(journal) <= USN_CLUSTERS * CLUSTER, "journal too large"
        img[USN_LCN * CLUSTER : USN_LCN * CLUSTER + len(journal)] = journal
        usn_size = USN_SPARSE_CLUSTERS * CLUSTER + len(journal)
        self.system_records(log_size, usn_size)
        # $MFT and its mirror.
        for number, rec in self.records.items():
            at = MFT_LCN * CLUSTER + number * RECORD
            img[at : at + RECORD] = protect(rec.memory(), 0x30)
        img[MFTMIRR_LCN * CLUSTER : MFTMIRR_LCN * CLUSTER + 4 * RECORD] = img[MFT_LCN * CLUSTER : MFT_LCN * CLUSTER + 4 * RECORD]
        # $Bitmap.
        bits = bytearray((self.clusters + 7) // 8)
        for c in range(self.clusters):
            if self.used[c]:
                bits[c // 8] |= 1 << (c % 8)
        img[BITMAP_LCN * CLUSTER : BITMAP_LCN * CLUSTER + len(bits)] = bits
        # Boot sector and its backup.
        boot = bytearray(SECTOR)
        boot[0:3] = b"\xebR\x90"
        boot[3:11] = b"NTFS    "
        struct.pack_into("<HB", boot, 0x0B, SECTOR, SPC)
        boot[0x15] = 0xF8
        struct.pack_into("<QQQ", boot, 0x28, self.clusters * SPC - 1, MFT_LCN, MFTMIRR_LCN)
        boot[0x40] = 0xF6
        boot[0x44] = 1
        struct.pack_into("<Q", boot, 0x48, 0x1234_5678_9ABC_DEF0)
        boot[510:512] = b"\x55\xaa"
        img[0:SECTOR] = boot
        img[len(img) - SECTOR :] = boot
        return img, kept, recs


def add_vss(snap: bytes, now: bytearray, store_lcn: int, created: int) -> int:
    """Write a VSS header, catalog and one store into `now` holding the old
    copy of every 16 KiB block that differs from `snap`. Returns the number of
    blocks copied."""
    store_start = store_lcn * CLUSTER
    catalog = store_start
    list_at = catalog + VSS_BLOCK
    data_at = list_at + 8 * VSS_BLOCK
    copies = []
    for b in range(0, store_start, VSS_BLOCK):
        if b < VSS_BLOCK:
            continue  # the header block is written below in both states
        if snap[b : b + VSS_BLOCK] != now[b : b + VSS_BLOCK]:
            copies.append(b)
    assert data_at + len(copies) * VSS_BLOCK <= len(now) - VSS_BLOCK, "store area too small"
    header = bytearray(SECTOR)
    header[0:16] = VSS_ID
    struct.pack_into("<II", header, 16, 1, 1)
    struct.pack_into("<Q", header, 48, catalog)
    now[0x1E00:0x2000] = header
    cat = bytearray(VSS_BLOCK)
    cat[0:16] = VSS_ID
    struct.pack_into("<II", cat, 16, 1, 2)
    store_id = bytes(range(16))
    e2 = 128
    struct.pack_into("<QQ", cat, e2, 2, len(now))
    cat[e2 + 16 : e2 + 32] = store_id
    struct.pack_into("<Q", cat, e2 + 48, created)
    e3 = e2 + 128
    struct.pack_into("<QQ", cat, e3, 3, list_at)
    cat[e3 + 16 : e3 + 32] = store_id
    now[catalog : catalog + VSS_BLOCK] = cat
    per_block = (VSS_BLOCK - 128) // 32
    blocks = max(1, (len(copies) + per_block - 1) // per_block)
    assert blocks <= 8
    for i in range(blocks):
        blk = bytearray(VSS_BLOCK)
        blk[0:16] = VSS_ID
        struct.pack_into("<II", blk, 16, 1, 3)
        nxt = list_at + (i + 1) * VSS_BLOCK if i + 1 < blocks else 0
        struct.pack_into("<Q", blk, 40, nxt)
        for j, b in enumerate(copies[i * per_block : (i + 1) * per_block]):
            stored = data_at + (i * per_block + j) * VSS_BLOCK
            struct.pack_into("<QQQII", blk, 128 + 32 * j, b, b, stored, 0, 0)
            now[stored : stored + VSS_BLOCK] = snap[b : b + VSS_BLOCK]
        now[list_at + i * VSS_BLOCK : list_at + (i + 1) * VSS_BLOCK] = blk
    return len(copies)


SCENARIOS = {
    # name: (deleted+reused, deleted not reused, live, overwrite fraction, log, vss)
    "s1": "records reused, log holds whole lives, no overwrite",
    "s2": "records reused, some fragments overwritten, log holds whole lives",
    "s3": "shadow copy before deletion, log wrapped past it, some fragments overwritten",
    "s4": "records reused, log wrapped: some files have only their deletion logged, some nothing",
    "s0": "deleted, records not reused (plain --metadata finds them)",
    "big": "s2 on a larger volume, for runtime and memory",
    "tiny": "s1 with a shadow copy too, small enough to keep as a test fixture",
    "z0": "ZIP, DOCX, XLSX and PPTX among the files, records not reused (D-154)",
    "z1": "ZIP, DOCX, XLSX and PPTX among the files, records reused, log holds whole lives (D-154)",
    "ztiny": "ZIP family and images, half the records reused, small enough to keep as a test fixture (D-154)",
}

ZIP_MIX = ["docx", "xlsx", "pptx", "zip", "png", "jpg"]


def build(scenario: str, seed: int, out: Path) -> dict:
    rng = random.Random(seed)
    clusters = {"big": 65536, "tiny": 2048, "ztiny": 2048}.get(scenario, 16384)
    vol = Volume(clusters, rng)
    vss = scenario in ("s3", "tiny")
    if vss:
        # The store area at the end: 8 MiB, or 1.5 MiB for the tiny image.
        vol.reserved_end = clusters - (384 if scenario == "tiny" else 2048)
        for c in range(vol.reserved_end, clusters):
            vol.used[c] = 1
    n_deleted = {"big": 120, "tiny": 3, "ztiny": 4}.get(scenario, 16)
    n_live = {"big": 40, "tiny": 1, "ztiny": 2}.get(scenario, 6)
    files: list[File] = []
    record = 64
    for i in range(n_deleted + n_live):
        # s0 to s4, big and tiny use JPEG and PNG only, as they did before the
        # ZIP family was kept by the record scan (D-154); z* mix all six.
        if scenario.startswith("z"):
            kind = ZIP_MIX[i % len(ZIP_MIX)]
        else:
            kind = "png" if i % 2 == 0 else "jpg"
        small = scenario in ("tiny", "ztiny")
        size = rng.randint(12_000, 20_000) if small else rng.randint(40_000, 160_000)
        data = file_bytes(rng, kind, size)
        clusters_needed = (len(data) + CLUSTER - 1) // CLUSTER
        pieces = min(rng.randint(3, 5), clusters_needed)
        runs = vol.allocate(clusters_needed, pieces)
        f = File(f"file{i:03}.{kind}", data, record, rng.randint(2, 40), runs, vol.tick())
        record += 1
        files.append(f)
        vol.create(f)
    deleted = files[:n_deleted]
    rng.shuffle(deleted)

    snapshot = None
    if vss:
        snapshot, _, _ = vol.render()
        snapshot = bytes(snapshot)
        for f in deleted:
            f.in_vss = True
    ops_before_delete = len(vol.ops)

    reuse = deleted if scenario not in ("s0", "z0") else []
    if scenario == "ztiny":
        # Half the records reused, so one fixture tests plain --metadata and
        # the history sources (D-154).
        reuse = deleted[: len(deleted) // 2]
    for i, f in enumerate(deleted):
        # Every third file is emptied before it is deleted.
        vol.delete(f, truncate=scenario not in ("s0", "z0") and i % 3 == 0)
    overwrite = {"s2": 0.5, "big": 0.5, "s3": 0.5}.get(scenario, 0.0)
    victims = reuse[: int(len(reuse) * overwrite)]
    new_files = []
    for f in reuse:
        # A new small file takes the freed record.
        g_data = rng.randbytes(rng.randint(3000, 9000))
        g_runs = vol.allocate((len(g_data) + CLUSTER - 1) // CLUSTER, 1)
        g = File(f"new_{f.name}.dat", g_data, f.record, f.seq + 1, g_runs, vol.tick())
        vol.create(g)
        new_files.append(g)
        f.reused = True
    for f in victims:
        # New data lands on one fragment of the deleted file.
        lcn, n = f.runs[rng.randrange(len(f.runs))]
        junk = rng.randbytes(n * CLUSTER)
        for c in range(lcn, lcn + n):
            vol.used[c] = 1
        vol.data[lcn * CLUSTER : (lcn + n) * CLUSTER] = junk
        f.overwritten = True

    # New files may also land on freed clusters: mark every deleted file
    # whose bytes are no longer all on disk.
    for f in deleted:
        on_disk = b"".join(bytes(vol.data[l * CLUSTER : (l + n) * CLUSTER]) for l, n in f.runs)
        if on_disk[: len(f.data)] != f.data:
            f.overwritten = True

    log_ops = vol.ops
    if scenario == "s3":
        # The log has wrapped past everything before the snapshot and the
        # deletions: only the new files' creation is left.
        log_ops = [op for op in vol.ops[ops_before_delete:] if op.file is None or op.file.startswith("new_")]
        for f in deleted:
            f.log = "none"
    elif scenario == "s4":
        quarter = len(deleted) // 4
        only_delete = {f.name for f in deleted[: 2 * quarter]}
        nothing = {f.name for f in deleted[2 * quarter : 3 * quarter]}
        kept_ops = []
        for idx, op in enumerate(vol.ops):
            if op.file in nothing:
                continue
            if op.file in only_delete and idx < ops_before_delete:
                continue
            kept_ops.append(op)
        log_ops = kept_ops
        for f in deleted:
            f.log = "delete_only" if f.name in only_delete else "none" if f.name in nothing else "full"
    img, kept, recs = vol.render(log_ops)
    blocks = 0
    if snapshot is not None:
        blocks = add_vss(snapshot, img, vol.reserved_end, FILETIME_BASE)
    out.mkdir(parents=True, exist_ok=True)
    (out / f"{scenario}.img").write_bytes(bytes(img))
    truth = {
        "scenario": scenario,
        "description": SCENARIOS[scenario],
        "seed": seed,
        "volume_bytes": len(img),
        "log_records_written": len(kept),
        "vss_blocks_copied": blocks,
        "files": [
            {
                "name": f.name,
                "sha256": hashlib.sha256(f.data).hexdigest(),
                "size": len(f.data),
                "record": f.record,
                "seq": f.seq,
                "fragments": len(f.runs),
                "state": f.state,
                "reused": f.reused,
                "overwritten": f.overwritten,
                "log": f.log if f.state == "deleted" else "full",
                "in_vss": f.in_vss,
                "truncated_before_delete": f.truncated,
            }
            for f in files
        ]
        + [
            {
                "name": g.name,
                "sha256": hashlib.sha256(g.data).hexdigest(),
                "size": len(g.data),
                "record": g.record,
                "seq": g.seq,
                "fragments": 1,
                "state": "live",
                "reused": False,
                "overwritten": False,
                "log": "full",
                "in_vss": False,
            }
            for g in new_files
        ],
    }
    (out / f"{scenario}.json").write_text(json.dumps(truth, indent=1))
    return truth


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--scenario", choices=sorted(SCENARIOS), required=True)
    parser.add_argument("--seed", type=int, default=153)
    parser.add_argument("--out", type=Path, required=True)
    args = parser.parse_args()
    truth = build(args.scenario, args.seed, args.out)
    print(f"{args.out / (args.scenario + '.img')}: {truth['volume_bytes']} bytes, {len(truth['files'])} files")
    return 0


if __name__ == "__main__":
    sys.exit(main())
