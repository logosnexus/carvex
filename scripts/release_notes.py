#!/usr/bin/env python3
"""Print the CHANGELOG.md section for a release version.

The section runs from ``## [VERSION]`` to the next level-two heading.  A
missing section is a hard error so a tag cannot publish empty release notes.
"""
from __future__ import annotations

import argparse
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent


def extract(text: str, version: str) -> str | None:
    heading = re.compile(rf"^## \[{re.escape(version)}\](?:[^\n]*)\n", re.MULTILINE)
    match = heading.search(text)
    if match is None:
        return None
    following = re.search(r"^## \[", text[match.end():], re.MULTILINE)
    end = match.end() + following.start() if following else len(text)
    return text[match.start():end].rstrip() + "\n"


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("version", help="version without a leading v, e.g. 0.3.1")
    parser.add_argument("--changelog", type=Path, default=ROOT / "CHANGELOG.md")
    parser.add_argument("--check", action="store_true",
                        help="only check that the section exists")
    args = parser.parse_args()

    version = args.version.removeprefix("v")
    try:
        text = args.changelog.read_text(encoding="utf-8")
    except OSError as exc:
        print(f"cannot read {args.changelog}: {exc}", file=sys.stderr)
        return 2

    notes = extract(text, version)
    if notes is None:
        print(f"CHANGELOG.md has no ## [{version}] section", file=sys.stderr)
        return 2
    if not args.check:
        sys.stdout.write(notes)
    return 0


if __name__ == "__main__":
    sys.exit(main())
