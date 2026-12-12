#!/usr/bin/env python3
"""Count image reads and write-stage syscalls of one CarveX run (H-46, C.7).

usage: strace_reads2.py [--expect-sha256 HEX] CARVEX IMAGE LOGICAL_BYTES -- [scan args...]
       strace_reads2.py --self-test [--threads 1,2,4] [--reads 400] [--size 4096]

Runs: strace -f -e trace=pread64,fsync,syncfs,mkdir,statx,rename carvex scan IMAGE ...
       -o <fresh dir> --quiet <args>
Reports the pread64 totals on the image descriptor (the descriptor with the
largest pread64 total), the container read ratio, and the write-stage syscall
counts.  `strace -f` splits a call that blocks into `<unfinished ...>` and
`<... pread64 resumed>` lines; both forms are counted (H-59), otherwise
threads > 1 under-count.  `--self-test` runs synthetic readers with a known
total at 1, 2 and 4 threads and fails unless every byte is attributed.
Linux only: other platforms print SKIP and exit 0.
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

FULL = re.compile(r"pread64\((\d+), .*, (\d+), (\d+)\) = (-?\d+)")
UNFINISHED = re.compile(r"pread64\((\d+)[ ,].*<unfinished \.\.\.>")
RESUMED = re.compile(r"<\.\.\. pread64 resumed>.*= (-?\d+)")
SYSCALLS = ("fsync", "syncfs", "mkdir", "statx", "rename")
SYSCALL_RX = {name: re.compile(r"\b%s\(" % name) for name in SYSCALLS}

READER = r"""
import os, sys, threading

path = sys.argv[1]
threads = int(sys.argv[2])
reads = int(sys.argv[3])
size = int(sys.argv[4])

# Keep one descriptor open so the workers never reuse the interpreter's fd 3
# (Python preads its own files there during startup).
hold = os.open(path, os.O_RDONLY)

def worker(tid):
    fd = os.open(path, os.O_RDONLY)
    print(fd, flush=True)
    try:
        base = tid * reads * size
        for index in range(reads):
            got = os.pread(fd, size, base + index * size)
            if len(got) != size:
                raise SystemExit(7)
    finally:
        os.close(fd)

pool = [threading.Thread(target=worker, args=(tid,)) for tid in range(threads)]
for thread in pool:
    thread.start()
for thread in pool:
    thread.join()
"""


def sha256_file(path: str) -> str:
    h = hashlib.sha256()
    with open(path, "rb") as fh:
        for block in iter(lambda: fh.read(1 << 20), b""):
            h.update(block)
    return h.hexdigest()


def parse_log(path: str):
    """Return (bytes_by_fd, calls_by_fd, syscalls, one_line, split)."""
    by_fd_bytes = collections.Counter()
    by_fd_calls = collections.Counter()
    syscalls = collections.Counter()
    pending = {}
    one_line = split = 0
    with open(path, errors="replace") as fh:
        for line in fh:
            head, _, _rest = line.partition(" ")
            if not head.isdigit():
                continue
            pid = head
            m = FULL.search(line)
            if m and "<unfinished" not in line:
                fd, _count, _offset, n = m.groups()
                n = int(n)
                if n > 0:
                    by_fd_bytes[fd] += n
                by_fd_calls[fd] += 1
                one_line += 1
                continue
            m = UNFINISHED.search(line)
            if m:
                pending[pid] = m.group(1)
                continue
            m = RESUMED.search(line)
            if m:
                fd = pending.pop(pid, None)
                if fd is not None:
                    n = int(m.group(1))
                    if n > 0:
                        by_fd_bytes[fd] += n
                    by_fd_calls[fd] += 1
                    split += 1
                continue
            if line.rstrip().endswith("<unfinished ...>"):
                continue
            for name, rx in SYSCALL_RX.items():
                if rx.search(line):
                    syscalls[name] += 1
    return by_fd_bytes, by_fd_calls, syscalls, one_line, split


def self_test(threads_list, reads: int, size: int) -> int:
    """Run known-total readers at 1, 2 and 4 threads through strace."""
    if shutil.which("strace") is None:
        print(json.dumps({"status": "SKIP", "reason": "strace not installed"}))
        return 0
    work = tempfile.mkdtemp(prefix="strace-reads-selftest-")
    try:
        blob = os.path.join(work, "blob")
        with open(blob, "wb") as fh:
            fh.write(b"\0" * (max(threads_list) * reads * size))
        rows = []
        for threads in threads_list:
            log = os.path.join(work, f"t{threads}.log")
            cmd = [
                "strace",
                "-f",
                "-qq",
                "-e",
                "trace=pread64",
                "-o",
                log,
                sys.executable,
                "-I",
                "-c",
                READER,
                blob,
                str(threads),
                str(reads),
                str(size),
            ]
            proc = subprocess.run(cmd, capture_output=True, text=True)
            if proc.returncode != 0:
                print(
                    json.dumps(
                        {
                            "status": "FAIL",
                            "threads": threads,
                            "reason": f"reader exited {proc.returncode}",
                        }
                    )
                )
                return 1
            by_fd, calls, _syscalls, one_line, split = parse_log(log)
            # Only the blob descriptors printed by the reader count; the
            # interpreter also preads its own files during startup.
            fds = {item for item in proc.stdout.split() if item.isdigit()}
            total = sum(by_fd.get(fd, 0) for fd in fds)
            counted_calls = sum(calls.get(fd, 0) for fd in fds)
            expected = threads * reads * size
            row = {
                "threads": threads,
                "bytes": total,
                "expected_bytes": expected,
                "calls": counted_calls,
                "expected_calls": threads * reads,
                "one_line_records": one_line,
                "split_records": split,
                "ok": total == expected and counted_calls == threads * reads,
            }
            rows.append(row)
        status = "OK" if all(row["ok"] for row in rows) else "FAIL"
        print(json.dumps({"status": status, "results": rows}))
        return 0 if status == "OK" else 1
    finally:
        shutil.rmtree(work, ignore_errors=True)


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("carvex", nargs="?")
    ap.add_argument("image", nargs="?")
    ap.add_argument("logical_bytes", nargs="?", type=int)
    ap.add_argument("--expect-sha256", default=None)
    ap.add_argument("--self-test", action="store_true")
    ap.add_argument("--threads", default="1,2,4")
    ap.add_argument("--reads", type=int, default=400)
    ap.add_argument("--size", type=int, default=4096)
    ap.add_argument("rest", nargs=argparse.REMAINDER)
    a = ap.parse_args()
    if not sys.platform.startswith("linux"):
        print(json.dumps({"status": "SKIP", "reason": "strace is Linux-only"}))
        return 0
    if a.self_test:
        threads = [int(item) for item in a.threads.split(",") if item]
        if not threads or a.reads <= 0 or a.size <= 0:
            print("FAIL: --threads/--reads/--size must be positive", file=sys.stderr)
            return 2
        return self_test(threads, a.reads, a.size)
    if not a.carvex or not a.image or a.logical_bytes is None:
        print(__doc__.strip(), file=sys.stderr)
        return 2
    args = [x for x in a.rest if x != "--"]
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
            "trace=pread64,fsync,syncfs,mkdir,statx,rename",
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
        by_fd_bytes, by_fd_calls, syscalls, one_line, split = parse_log(log)
        image_fd = max(by_fd_bytes, key=by_fd_bytes.get) if by_fd_bytes else None
        read_bytes = by_fd_bytes[image_fd] if image_fd else 0
        result = {
            "status": "OK",
            "rc": proc.returncode,
            "image_sha256": image_sha,
            "image_bytes": os.path.getsize(a.image),
            "logical_bytes": a.logical_bytes,
            "pread_calls": by_fd_calls[image_fd] if image_fd else 0,
            "read_bytes": read_bytes,
            "read_ratio": round(read_bytes / a.logical_bytes, 3)
            if a.logical_bytes
            else None,
            "write_syscalls": dict(syscalls),
            "one_line_records": one_line,
            "split_records": split,
            "stderr_tail": proc.stderr.decode(errors="replace").strip().splitlines()[-8:],
        }
        print(json.dumps(result))
        return 0 if proc.returncode == 0 else 1
    finally:
        shutil.rmtree(work, ignore_errors=True)


if __name__ == "__main__":
    sys.exit(main())
