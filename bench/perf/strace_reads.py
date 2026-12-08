#!/usr/bin/env python3
"""Count image reads and write-stage syscalls of one CarveX run (H-46, C.7).

usage: strace_reads.py [--expect-sha256 HEX] CARVEX IMAGE LOGICAL_BYTES -- [scan args...]

Runs: strace -f -e trace=pread64,fsync,mkdir,statx,rename carvex scan IMAGE ...
       -o <fresh dir> --quiet <args>
Reports the pread64 totals on the image descriptor (the descriptor with the
largest pread64 total), the container read ratio, and the write-stage syscall
counts.  Linux only: other platforms print SKIP and exit 0.
"""
import argparse
import collections
import hashlib
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile


def sha256_file(path: str) -> str:
    h = hashlib.sha256()
    with open(path, "rb") as fh:
        for block in iter(lambda: fh.read(1 << 20), b""):
            h.update(block)
    return h.hexdigest()


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("carvex")
    ap.add_argument("image")
    ap.add_argument("logical_bytes", type=int)
    ap.add_argument("--expect-sha256", default=None)
    ap.add_argument("rest", nargs=argparse.REMAINDER)
    a = ap.parse_args()
    args = [x for x in a.rest if x != "--"]
    if not sys.platform.startswith("linux"):
        print(json.dumps({"status": "SKIP", "reason": "strace is Linux-only"}))
        return 0
    if shutil.which("strace") is None:
        print(json.dumps({"status": "SKIP", "reason": "strace not installed"}))
        return 0
    image_sha = sha256_file(a.image)
    if a.expect_sha256 and image_sha != a.expect_sha256:
        print(
            f"FATAL: {a.image} sha256 {image_sha} does not match the pinned "
            f"{a.expect_sha256}",
            file=sys.stderr,
        )
        return 1

    work = tempfile.mkdtemp(prefix="strace-reads-")
    out = os.path.join(work, "out")
    log = os.path.join(work, "st.txt")
    try:
        cmd = [
            "strace",
            "-f",
            "-o",
            log,
            "-e",
            "trace=pread64,fsync,mkdir,statx,rename",
            a.carvex,
            "scan",
            a.image,
            "-o",
            out,
            "--quiet",
        ] + args
        proc = subprocess.run(
            cmd, check=False, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE
        )
        rx = re.compile(r"pread64\((\d+), .*, (\d+), (\d+)\) = (\d+)")
        totals = collections.Counter()
        calls = collections.Counter()
        syscalls = collections.Counter()
        with open(log, errors="replace") as fh:
            for line in fh:
                m = rx.search(line)
                if m:
                    fd, _buf, _count, n = m.groups()
                    totals[fd] += int(n)
                    calls[fd] += 1
                    continue
                for name in ("fsync", "mkdir", "statx", "rename"):
                    if re.search(r"\b%s\(" % name, line) and not line.rstrip().endswith(
                        "<unfinished ...>"
                    ):
                        syscalls[name] += 1
        image_fd = max(totals, key=totals.get) if totals else None
        read_bytes = totals[image_fd] if image_fd else 0
        result = {
            "status": "OK",
            "rc": proc.returncode,
            "image_sha256": image_sha,
            "image_bytes": os.path.getsize(a.image),
            "logical_bytes": a.logical_bytes,
            "pread_calls": calls[image_fd] if image_fd else 0,
            "read_bytes": read_bytes,
            "read_ratio": round(read_bytes / a.logical_bytes, 3)
            if a.logical_bytes
            else None,
            "write_syscalls": dict(syscalls),
            "stderr_tail": proc.stderr.decode(errors="replace").strip().splitlines()[-8:],
        }
        print(json.dumps(result))
        return 0 if proc.returncode == 0 else 1
    finally:
        shutil.rmtree(work, ignore_errors=True)


if __name__ == "__main__":
    sys.exit(main())
