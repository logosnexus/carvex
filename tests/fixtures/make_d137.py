#!/usr/bin/env python3
"""Provenance of the D-137 fixtures (DOCX, XLSX, SQLite).

Usage: python3 make_d137.py OUT_DIR

The committed files were made with this script. It needs LibreOffice
(`soffice`), python-docx and openpyxl for the OOXML files and only the
standard library for SQLite. The writers differ in the ZIP layout they
produce, which is what the tests exercise:

- d137_libreoffice.docx: every entry uses a data descriptor (flag bit 3) and
  [Content_Types].xml is the last entry.
- d137_pydocx.docx: sizes in the local headers, [Content_Types].xml first, a
  PNG picture stored in word/media.
- d137_openpyxl.xlsx: sizes in the local headers, [Content_Types].xml last.
- d137_autovac.sqlite: 1 KiB pages, auto-vacuum (pointer-map pages), an index,
  a WITHOUT ROWID table, overflow chains and a freelist.
- d137_wal.sqlite: 512-byte pages, WAL mode, checkpointed.
"""
import os, random, shutil, sqlite3, struct, subprocess, sys, tempfile, zlib


def png(w, h, rng):
    raw = b"".join(b"\0" + bytes(rng.getrandbits(8) for _ in range(w * 3)) for _ in range(h))

    def chunk(t, d):
        return struct.pack(">I", len(d)) + t + d + struct.pack(">I", zlib.crc32(t + d) & 0xFFFFFFFF)

    ihdr = struct.pack(">IIBBBBB", w, h, 8, 2, 0, 0, 0)
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", ihdr) + chunk(b"IDAT", zlib.compress(raw, 0)) + chunk(b"IEND", b"")


def sqlite_db(path, page_size, auto_vacuum, wal, rows, rng):
    if os.path.exists(path):
        os.remove(path)
    con = sqlite3.connect(path)
    con.execute(f"PRAGMA page_size={page_size}")
    con.execute(f"PRAGMA auto_vacuum={auto_vacuum}")
    con.execute("CREATE TABLE notes(id INTEGER PRIMARY KEY, title TEXT, body BLOB)")
    con.execute("CREATE INDEX notes_title ON notes(title)")
    con.execute("CREATE TABLE kv(k TEXT PRIMARY KEY, v TEXT) WITHOUT ROWID")
    con.execute("CREATE VIEW recent AS SELECT * FROM notes")
    for i in range(rows):
        body = bytes(rng.getrandbits(8) for _ in range(rng.choice([8, 90, 1500, 3000])))
        con.execute("INSERT INTO notes(title, body) VALUES (?, ?)", (f"note {i} " + "x" * rng.randint(0, 200), body))
        con.execute("INSERT INTO kv VALUES (?, ?)", (f"key{i}", "v" * rng.randint(1, 900)))
    con.commit()
    con.execute("DELETE FROM notes WHERE id % 3 = 0")
    con.commit()
    if wal:
        con.execute("PRAGMA journal_mode=WAL")
        con.commit()
        con.execute("PRAGMA wal_checkpoint(TRUNCATE)")
    con.close()


def main():
    out = sys.argv[1]
    os.makedirs(out, exist_ok=True)
    rng = random.Random(137)
    sqlite_db(os.path.join(out, "d137_autovac.sqlite"), 1024, 1, False, 40, rng)
    sqlite_db(os.path.join(out, "d137_wal.sqlite"), 512, 0, True, 25, rng)

    import docx  # python-docx
    import openpyxl

    work = tempfile.mkdtemp()
    pic = os.path.join(work, "pic.png")
    with open(pic, "wb") as f:
        f.write(png(24, 16, rng))
    document = docx.Document()
    document.add_heading("Carving test", 0)
    for i in range(30):
        document.add_paragraph(f"Paragraph {i} " + "text " * rng.randint(3, 20))
    document.add_picture(pic)
    document.save(os.path.join(out, "d137_pydocx.docx"))

    book = openpyxl.Workbook()
    sheet = book.active
    for i in range(300):
        sheet.append([i, rng.random(), f"row {i}"])
    book.create_sheet("Second")["A1"] = "hello"
    book.save(os.path.join(out, "d137_openpyxl.xlsx"))

    html = os.path.join(work, "d137_libreoffice.html")
    with open(html, "w") as f:
        f.write("<html><body><h1>Report</h1>")
        for i in range(60):
            f.write(f"<p>Paragraph {i} lorem ipsum dolor sit amet {rng.random()}</p>")
        f.write("</body></html>")
    subprocess.run(
        ["soffice", "--headless", "--convert-to", "docx:MS Word 2007 XML", "--outdir", work, html],
        check=True,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    shutil.copy(os.path.join(work, "d137_libreoffice.docx"), os.path.join(out, "d137_libreoffice.docx"))
    shutil.rmtree(work)
    for name in sorted(os.listdir(out)):
        if name.startswith("d137_"):
            print(name, os.path.getsize(os.path.join(out, name)))


if __name__ == "__main__":
    main()
