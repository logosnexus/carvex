#!/usr/bin/env python3
"""Pre-planted symlink at the predictable temp name (CWE-59 / CWE-377) -- H-58.

usage: symlink_poc.py CARVEX IMAGE WORKDIR

The parent creates OUT/00001_png_<offset>.png.tmp<pid>-1 as a symlink to a
victim file before the child runs carvex.  Before H-58, File::create followed
the symlink, overwrote the victim with the PNG bytes and published the final
output as a symlink.  After H-58 the temp name is unpredictable and opened with
O_CREAT|O_EXCL, so the victim and the published file are untouched.
"""
import json
import os
import shutil
import subprocess
import sys


def main() -> int:
    carvex, image, work = sys.argv[1:4]
    out = os.path.join(work, "symout")
    victim = os.path.join(work, "victim.txt")
    report = os.path.join(work, "sym.json")
    shutil.rmtree(out, ignore_errors=True)
    os.makedirs(out)
    if os.path.exists(report):
        os.unlink(report)
    with open(victim, "w") as fh:
        fh.write("PRECIOUS EXAMINER NOTES\n")
    r, w = os.pipe()
    pid = os.fork()
    if pid == 0:
        os.close(w)
        os.read(r, 1)  # wait until the symlink exists
        os.execv(
            carvex,
            [
                carvex,
                "scan",
                image,
                "-o",
                out,
                "--force",
                "--mode",
                "raw",
                "--no-fs",
                "--threads",
                "1",
                "--quiet",
                "--json-report",
                report,
            ],
        )
    name = "00001_png_00000000018fb1e0.png"  # first output of the benchmark image
    os.symlink(victim, os.path.join(out, f"{name}.tmp{pid}-1"))
    os.write(w, b"x")
    os.close(w)
    os.close(r)
    _, status = os.waitpid(pid, 0)
    with open(victim, "rb") as fh:
        starts = fh.read(8)
    final = os.path.join(out, name)
    result = {
        "rc": os.waitstatus_to_exitcode(status),
        "victim_starts_with": starts.decode("latin-1"),
        "victim_unchanged": starts == b"PRECIOUS",
        "final_is_symlink": os.path.islink(final),
        "final_is_regular": os.path.isfile(final) and not os.path.islink(final),
        "report": os.path.exists(report),
    }
    print(json.dumps(result))
    return 0 if result["victim_unchanged"] and result["final_is_regular"] else 1


if __name__ == "__main__":
    sys.exit(main())
