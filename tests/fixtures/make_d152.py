#!/usr/bin/env python3
"""Provenance of the D-152 fixture.

Usage: python3 make_d152.py OUT_DIR

The committed file was made with this script and the standard library only.

- d152_btree.sqlite: 1 KiB pages and rows that fit on their pages, so nearly
  every page is a table or index b-tree page: an ordinary database, unlike the
  D-137 fixtures, which are mostly overflow pages. Used to measure how often a
  split database can be stitched when its pages are checkable.
"""
import os, random, sqlite3, sys


def main():
    out = sys.argv[1]
    os.makedirs(out, exist_ok=True)
    path = os.path.join(out, "d152_btree.sqlite")
    if os.path.exists(path):
        os.remove(path)
    rng = random.Random(152)
    words = "abcdefghijklmnopqrstuvwxyz "
    con = sqlite3.connect(path)
    con.execute("PRAGMA page_size=1024")
    con.execute("PRAGMA journal_mode=DELETE")
    con.execute("CREATE TABLE notes(id INTEGER PRIMARY KEY, title TEXT, body TEXT)")
    con.execute("CREATE INDEX notes_title ON notes(title)")
    for i in range(1, 501):
        title = f"note {i:05d} " + "".join(rng.choices(words, k=12))
        body = "".join(rng.choices(words, k=rng.randint(40, 110)))
        con.execute("INSERT INTO notes VALUES (?, ?, ?)", (i, title, body))
    con.commit()
    con.close()


if __name__ == "__main__":
    main()
