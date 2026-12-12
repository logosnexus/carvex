# CarveX 0.3.1 prebuilt binaries

These binaries were rebuilt after the follow-up rounds D-116 through D-126
(the last one is the terminal UI), build commit
`c45e616011e348bb08e16081ccf38b49bd08e127` (descendant of the previous dist
build `e262b653aade8450e8398dc650cf6b2adfaa7dab` and of release tag `v0.3.1`
at `d5be769b93c5a9989cd53a69d7d662c10eb13996`). Both report `carvex 0.3.1` and
write `tool_info.commit = c45e616011e3` in schema-2 reports. Neither build
prints a compiler warning, and the same tree passes
`cargo clippy --all-targets --all-features -D warnings` for the Linux,
`x86_64-pc-windows-gnu` and `x86_64-apple-darwin` targets.

Carved output is byte-identical to the previous dist build. The 254-file
`DeletedImage` digest is
`6b40d71666f165cc20e02d37d4d84671470243c985890cf1d245be6ec6316c64`
(10,543,163 bytes) on both the E01 and its raw twin, and the output trees of
the four benchmark images (`mixed_fat32`, `mixed_ntfs`, `all-deleted_fat32`,
`all-deleted_ntfs`) hash the same with the previous and the new Linux binary.
The candidate list, order and `--max-candidates` quota are unchanged. What did
change is what the terminal shows and some exit statuses, listed below.

## Changes since the previous dist build (`e262b65`)

- **D-126, terminal UI:** one presentation layer (`src/ui`) replaces the
  scattered `println!`/`eprintln!` calls. On a terminal a run shows a banner,
  an aligned configuration block, `[HH:MM:SS] [*]` log lines (UTC), one status
  line that redraws in place, one `[+]` line per carved file, a results table
  by type and a footer ending in `ending @`. New flags, all additive:
  `--no-banner`, `--json` (one JSON object per finding on stdout, then a
  summary object), `--log-file`, `-vv`, `--debug`, `--color auto|always|never` and
  `--no-color`; `NO_COLOR` and `TERM=dumb` are honoured and `--help` is
  grouped. stderr is for people, stdout for command output and `--json`. The
  summary and report-path lines moved from stdout to stderr, `-q` keeps
  findings and warnings, and a fatal error is one `[ERROR]` line plus a
  `hint:`. See `docs/UI.md` and D-126 in `docs/DECISIONS.md`.
- **D-116 (H-53):** a repair rejected as too large no longer leaves its memory
  permit charged. Before, the next untimed reservation waited for ever and
  neither `--time-budget` nor SIGINT could end it.
- **D-120 (H-53):** a rebuilt file larger than `--max-memory` no longer drops
  the candidate. The file is carved unrepaired with a `repair reason:` note, so
  a run that exited 3 only because of this now exits 0.
- **D-117 / D-121 (H-58):** carvex creates output directories `0755` (a umask
  can only remove bits), so a default run under umask 002 no longer warns
  `OUTPUT_DIR_INSECURE` about a directory it made itself. A pre-existing group-
  or world-writable directory still warns.
- **D-118 (H-55):** the absolute 2^26 chunk cap on an E01 table applies only
  without a byte budget; with `--max-memory` the table (about 48 B per chunk)
  is checked against the budget when the image opens.
- **D-119 (H-47):** the PDF partial-revision guard reads the last 64 bytes of
  the tail window, not the first 64, so a crafted tail no longer keeps the
  window growing (read amplification 2.002x before, 1.003x after).
- **D-122 / D-123 (H-60):** a third SIGINT exits at once with status 130, the
  escape for a run blocked where no stop check can run. The exit status is
  decided after the report is written: 130 after a second SIGINT wherever it
  lands, else 4 after one, else 3 for an incomplete run, else 0.
- **D-125 (H-55):** a stop while an E01 image is opening (SIGINT or an expired
  `--time-budget`) exits with the stop's status (4, 3 or 130) instead of 1, and
  no report is written because nothing was scanned.
- **D-124 (H-22):** five `too_many_arguments` allows removed; refactor only.

| File | Platform | Notes |
|---|---|---|
| `carvex-linux-x86_64` | Linux x86_64 | glibc-linked PIE, x86_64-unknown-linux-gnu, stripped; minimum GLIBC 2.34 |
| `carvex-windows-x86_64.exe` | Windows x86_64 | PE32+, GNU toolchain (x86_64-pc-windows-gnu) |
| `SHA256SUMS` | — | SHA-256 checksums for the two binaries |

## R2-02 / H-15 allocator note

The 0.3.0 static musl Linux binary failed X23/R5. For 0.3.1, the shipped Linux
binary is glibc-linked (`x86_64-unknown-linux-gnu`) and passes X23/R5. A musl
build from the same 0.3.1 line was measured and **not shipped** because it failed
X23 (default 2.452s vs 1t 1.048s, 2.34x) and R5 (5.020s, target <= 1.0s).
Minimum required GLIBC version is 2.34 (from ELF symbol versions). No allocator
dependency was added; remedy is the glibc-linked Linux binary (R2-02).

## Build environment

- Date: 2026-12-12
- Host: Linux x86_64 (Kali container)
- Rust toolchain: rustc 1.100.0 (0ef1bc386 2026-11-09), pinned by
  `rust-toolchain.toml`
- Targets: `x86_64-unknown-linux-gnu`, `x86_64-pc-windows-gnu`
- Windows linker: `/usr/bin/x86_64-w64-mingw32-gcc`
- Windows strip: `/usr/bin/x86_64-w64-mingw32-strip`
- Wine: `/usr/bin/wine` (wine32 missing; the PE32+ binary runs anyway)
- Source: tracked tree at
  `c45e616011e348bb08e16081ccf38b49bd08e127`; `CARVEX_GIT_COMMIT` names that
  commit so a worktree with unrelated untracked files still embeds the shipped
  revision. The build used an empty `CARGO_TARGET_DIR`: `build.rs` does not
  re-run when only `CARVEX_GIT_COMMIT` changes, so a cached build script could
  embed an older hash.

## Build commands

```bash
# from repository root at c45e616011e3 with a clean tracked tree
CARVEX_GIT_COMMIT=c45e616011e3 cargo build --release --locked --target x86_64-unknown-linux-gnu
CARVEX_GIT_COMMIT=c45e616011e3 cargo build --release --locked --target x86_64-pc-windows-gnu
cp target/x86_64-unknown-linux-gnu/release/carvex dist/carvex-linux-x86_64
cp target/x86_64-pc-windows-gnu/release/carvex.exe dist/carvex-windows-x86_64.exe
strip dist/carvex-linux-x86_64
x86_64-w64-mingw32-strip dist/carvex-windows-x86_64.exe
(cd dist && sha256sum carvex-linux-x86_64 carvex-windows-x86_64.exe > SHA256SUMS)
CI=true bash scripts/check_dist.sh   # DIST OK version=0.3.1
```

## Checksums

```text
c9ccb0f1a4aa9fa1c71dc5a177825fabaff1d803895ade28ceab91fbbc39f7ba  carvex-linux-x86_64
b896168c307f70b9938bf36083ecee11953e224953494e2213ec4f48826a60f4  carvex-windows-x86_64.exe
```

## Execution evidence

The exact files in this directory were executed before commit, on 2026-12-12.

### Linux (glibc, native)

- `--version`: `carvex 0.3.1`
- `info bench/images/mixed_fat32.img`: identified FAT32 (62.0 MiB), volume
  CARVEXFAT
- `scan bench/images/mixed_fat32.img -o <tmp>/out --json-report
  <tmp>/report.json`: carved 20 files; report `tool_info.version=0.3.1`,
  `tool_info.commit=c45e616011e3`,
  `tool_info.inflate_backend=miniz_oxide 0.9.1 (flate2 1.1.11)`; the output
  tree digest is `0747b3fa0f81ef926188904dff71e1729211fd8b5d4170ee1066efc1bdd21b63`
  (20 files, 6,327,552 bytes)
- `scan DeletedImage.e01 --mode raw --no-fs` and the raw twin (made by
  `bench/perf/e01raw.py`) both produce the 254-file digest
  `6b40d71666f165cc20e02d37d4d84671470243c985890cf1d245be6ec6316c64`
  (10,543,163 bytes)
- Same scan of the four benchmark images with the previous and the new binary:
  identical output trees (`mixed_fat32` `0747b3fa0f81ef92`, `mixed_ntfs`
  `062b6cc254b3ab5f`, `all-deleted_fat32` `749677114d20e1bd`,
  `all-deleted_ntfs` `b599430818013f29`, first 16 hex digits of the tree
  digest)
- Review repro (`scripts/review_repro.py --assert --ntfs-image
  bench/images/all-deleted_ntfs.img --fat32-image
  bench/images/all-deleted_fat32.img --xfail scripts/repro_xfail.txt`):
  **34 scenarios, 0 failures, 0 XPASS, 2 skipped** (X08 needs the RSS harness;
  X17 needs qemu-img).

### Windows (PE32+, Wine)

This is Wine, not Windows: the first execution of the Windows build of the new
terminal UI is the GitHub Actions `windows-latest` jobs.

- `wine carvex-windows-x86_64.exe --version`: `carvex 0.3.1`
- `wine carvex-windows-x86_64.exe info
  Z:/home/kali/carvex/bench/images/mixed_fat32.img`: identified FAT32
  (62.0 MiB), volume CARVEXFAT
- `wine carvex-windows-x86_64.exe scan ... --json-report ...`: carved 20 files;
  report `tool_info.version=0.3.1`, `tool_info.commit=c45e616011e3`,
  `tool_info.inflate_backend=miniz_oxide 0.9.1 (flate2 1.1.11)`; the output
  tree digest is the same `0747b3fa0f81ef92...` as on Linux
- `--color always` writes ANSI colour, the banner and the `ending @` footer to
  stderr; `--json` writes 21 lines of JSON to stdout (20 findings and a
  summary) that all parse

## X23 / R5 / G8 (shipped Linux glibc binary)

X23 and R5 were re-measured for this rebuild on 2026-12-12 (median of three
runs each) next to the previous dist binary, on the same host and images; G8
uses `scripts/perf_gate.py`.

| Metric | New | Previous dist | Target | Status |
|---|---:|---:|---:|---|
| X23 `--threads 1` | 0.564s | 0.510s | - | measured |
| X23 default threads | 0.160s | 0.211s | <= 1.10x threads 1 | PASS (0.284x) |
| R5 (64 MiB fake JPEG headers) | 0.331s | 0.331s | <= 1.0s | PASS |

### G8 perf gate (`scripts/perf_gate.py --carvex dist/carvex-linux-x86_64`)

| Scenario | Median | Baseline ratio | Status |
|---|---:|---:|---|
| `s9_4m` | 0.149s | 0.380x committed baseline 0.392s | PASS |
| `rand64m` | 0.033s | 1.114x committed baseline 0.030s | printed above 1.10x, `PERF GREEN` |

The `rand64m` ratio is wall-time sensitive on this host (observed 1.04x – 1.55x
over repeated runs); the frozen gate only fails it above the absolute scenario
limit unless it is run with `--strict`, which CI does not use. Against the
previous dist binary, interleaved 15 times on the same image, the new binary
measures `rand64m` 0.033s vs 0.032s (1.027x) and `s9_4m` 0.159s vs 0.180s
(0.885x), so the 1.114x is the host's timing noise at 30 ms and not a change in
the binary.

## Not shipped

- `carvex-linux-x86_64-musl` (x86_64-unknown-linux-musl): measured from the
  0.3.1 release line; X23 default 2.452s vs 1t 1.048s (2.34x, FAIL) and R5
  5.020s (FAIL). Not included as a shipped Linux binary because R2-02 requires
  every shipped Linux binary to pass X23 and R5.
