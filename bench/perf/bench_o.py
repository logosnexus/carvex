#!/usr/bin/env python3
"""Throughput/identity benchmark for CarveX on one image (H-46, C.7).

usage: bench_o.py --carvex BIN --image IMG [--reps N] [--label L] [--out JSON]
                  [--expect-sha256 HEX] [--cold] [--workdir DIR] -- <scan args>

Measures wall time, user+sys CPU (RUSAGE_CHILDREN), peak VmHWM (polled from
/proc/<pid>/status), the report counters, and an order-independent digest of
the output tree (name + SHA-256 of every output file).  One JSON line per case
is printed and, with --out, appended to a JSONL file.

The image hash is verified before any run when --expect-sha256 is given: a
mismatch is an error, never a benchmark result.  Absolute seconds are always
session-local; compare ratios produced by scripts/perf_gate_o.py.
"""
import argparse
import hashlib
import json
import os
import resource
import shutil
import statistics
import subprocess
import sys
import tempfile
import time


def sha256_file(path: str) -> str:
    h = hashlib.sha256()
    with open(path, "rb") as fh:
        while True:
            block = fh.read(1 << 20)
            if not block:
                break
            h.update(block)
    return h.hexdigest()


def fadvise(path: str) -> None:
    try:
        fd = os.open(path, os.O_RDONLY)
        os.posix_fadvise(fd, 0, 0, os.POSIX_FADV_DONTNEED)
        os.close(fd)
    except (AttributeError, OSError):
        pass


def tree_digest(root: str):
    entries = []
    total = 0
    for dirpath, _dirnames, filenames in os.walk(root):
        for name in filenames:
            path = os.path.join(dirpath, name)
            rel = os.path.relpath(path, root).replace(os.sep, "/")
            digest = sha256_file(path)
            entries.append((rel, digest))
            total += os.path.getsize(path)
    entries.sort()
    h = hashlib.sha256()
    for rel, digest in entries:
        h.update(f"{rel}\0{digest}\n".encode())
    return h.hexdigest(), len(entries), total


def peak_rss_mib(pid: int) -> int:
    try:
        with open(f"/proc/{pid}/status") as fh:
            for line in fh:
                if line.startswith("VmHWM"):
                    return int(line.split()[1])
    except (OSError, ValueError):
        pass
    return 0


def one(carvex, image, args, workdir, cold):
    out = os.path.join(workdir, "out")
    shutil.rmtree(out, ignore_errors=True)
    rep = os.path.join(workdir, "rep.json")
    try:
        os.unlink(rep)
    except OSError:
        pass
    if cold:
        fadvise(image)
    cmd = [carvex, "scan", image, "-o", out, "--quiet", "--json-report", rep]
    cmd += args
    t0 = time.monotonic()
    proc = subprocess.Popen(cmd, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)
    peak = 0
    while proc.poll() is None:
        peak = max(peak, peak_rss_mib(proc.pid))
        time.sleep(0.01)
    wall = time.monotonic() - t0
    peak = max(peak, peak_rss_mib(proc.pid))
    err = proc.stderr.read().decode(errors="replace")
    return wall, peak, proc.returncode, err, out, rep


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--carvex", required=True)
    ap.add_argument("--image", required=True)
    ap.add_argument("--expect-sha256", default=None)
    ap.add_argument("--reps", type=int, default=3)
    ap.add_argument("--label", default="")
    ap.add_argument("--cold", action="store_true")
    ap.add_argument("--out")
    ap.add_argument("--workdir", default=None)
    ap.add_argument("rest", nargs=argparse.REMAINDER)
    a = ap.parse_args()
    args = [x for x in a.rest if x != "--"]
    if a.reps < 1:
        print("--reps must be positive", file=sys.stderr)
        return 2

    image_sha = sha256_file(a.image)
    if a.expect_sha256 and image_sha != a.expect_sha256:
        print(
            f"FATAL: {a.image} sha256 {image_sha} does not match the pinned "
            f"{a.expect_sha256}",
            file=sys.stderr,
        )
        return 1

    workdir = a.workdir or tempfile.mkdtemp(prefix="carvex-bench-")
    os.makedirs(workdir, exist_ok=True)
    image_bytes = os.path.getsize(a.image)
    walls, cpus, rss = [], [], []
    digests = set()
    last = {}
    try:
        for _ in range(a.reps):
            before = resource.getrusage(resource.RUSAGE_CHILDREN)
            wall, peak, rc, err, out, rep = one(
                a.carvex, a.image, args, workdir, a.cold
            )
            after = resource.getrusage(resource.RUSAGE_CHILDREN)
            cpu = (after.ru_utime - before.ru_utime) + (
                after.ru_stime - before.ru_stime
            )
            walls.append(wall)
            cpus.append(cpu)
            rss.append(peak / 1024.0)
            digest, files, out_bytes = (
                tree_digest(out) if os.path.isdir(out) else ("-", 0, 0)
            )
            digests.add(digest)
            report = {}
            if os.path.exists(rep):
                with open(rep) as fh:
                    report = json.load(fh)
            last = {
                "rc": rc,
                "files": files,
                "out_bytes": out_bytes,
                "digest": digest,
                "bytes_scanned": report.get("bytes_scanned"),
                "stats": report.get("stats"),
                "warnings": [w.get("code") for w in report.get("warnings", [])],
                "stderr_tail": err.strip().splitlines()[-1:] if err.strip() else [],
            }
        med = statistics.median(walls)
        logical = last.get("bytes_scanned") or image_bytes
        result = {
            "label": a.label,
            "carvex": os.path.abspath(a.carvex),
            "image": os.path.abspath(a.image),
            "image_sha256": image_sha,
            "image_bytes": image_bytes,
            "args": args,
            "reps": a.reps,
            "wall_median_s": round(med, 3),
            "wall_min_s": round(min(walls), 3),
            "wall_max_s": round(max(walls), 3),
            "cpu_median_s": round(statistics.median(cpus), 3),
            "rss_peak_mib": round(max(rss), 1),
            "logical_bytes": logical,
            "mib_s_median": round(logical / 2**20 / med, 1),
            "distinct_digests": len(digests),
            **last,
        }
        print(json.dumps(result))
        if a.out:
            with open(a.out, "a") as fh:
                fh.write(json.dumps(result) + "\n")
    finally:
        if a.workdir is None:
            shutil.rmtree(workdir, ignore_errors=True)
    return 0


if __name__ == "__main__":
    sys.exit(main())
