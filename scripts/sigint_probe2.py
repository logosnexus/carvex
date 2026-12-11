#!/usr/bin/env python3
"""H-60 double-SIGINT probe with strace fsync delay injection.

usage: sigint_probe2.py BIN IMAGE ROOT DELAY GAP

Sends two SIGINTs (DELAY seconds after start, GAP apart) to the process group
of a scan whose fsyncs are held by strace.  Prints one JSON line: exit code,
published files, leftover temporaries, whether the report exists, and whether
the report indexes exactly the published files.
"""
import json
import os
import shutil
import signal
import subprocess
import sys
import time

bin_, image, root, delay, gap = (
    sys.argv[1],
    sys.argv[2],
    sys.argv[3],
    float(sys.argv[4]),
    float(sys.argv[5]),
)
out, rep = os.path.join(root, "sig-out"), os.path.join(root, "sig-rep.json")
shutil.rmtree(out, ignore_errors=True)
if os.path.exists(rep):
    os.unlink(rep)
cmd = [
    "strace",
    "-f",
    "-o",
    "/dev/null",
    "-e",
    "trace=fsync",
    "-e",
    "inject=fsync:delay_enter=100000",
    bin_,
    "scan",
    image,
    "-o",
    out,
    "--quiet",
    "--json-report",
    rep,
    "--mode",
    "raw",
    "--no-fs",
    "--threads",
    "1",
    "--sync",
    "batch",
]
p = subprocess.Popen(
    cmd,
    stdout=subprocess.DEVNULL,
    stderr=subprocess.DEVNULL,
    preexec_fn=os.setsid,
)
time.sleep(delay)
# Signal the process group: strace forwards SIGINT to the tracee.
os.killpg(p.pid, signal.SIGINT)
time.sleep(gap)
os.killpg(p.pid, signal.SIGINT)
try:
    p.wait(timeout=30)
except subprocess.TimeoutExpired:
    os.killpg(p.pid, signal.SIGKILL)
    print("HUNG")
files = (
    [os.path.join(dp, n) for dp, _d, fns in os.walk(out) for n in fns]
    if os.path.isdir(out)
    else []
)
tmp = [os.path.basename(f) for f in files if ".tmp" in os.path.basename(f)]
published = sorted(
    os.path.relpath(f, out) for f in files if ".tmp" not in os.path.basename(f)
)
listed = []
if os.path.exists(rep):
    with open(rep) as handle:
        listed = sorted(row["path"] for row in json.load(handle)["files"])
print(
    json.dumps(
        dict(
            rc=p.returncode,
            published=len(published),
            tmp_leftovers=len(tmp),
            example=tmp[:2],
            report=os.path.exists(rep),
            report_files=len(listed),
            same=listed == published,
        )
    )
)
