# CarveX 0.3.1 prebuilt binaries

These binaries were rebuilt from current `main` after the Part Q rounds
(H-53 through H-63), build commit
`e262b653aade8450e8398dc650cf6b2adfaa7dab` (descendant of release tag
`v0.3.1` at `d5be769b93c5a9989cd53a69d7d662c10eb13996`). Both report
`carvex 0.3.1` and write `tool_info.commit = e262b653aade` in schema-2
reports. The Windows executable is also built warning-free under CI's global
`-D warnings` setting.

Scan output is byte-identical to the previous dist build: the 254-file
`DeletedImage` digest is
`6b40d71666f165cc20e02d37d4d84671470243c985890cf1d245be6ec6316c64`
(10,543,163 bytes) before and after, on both the raw and the E01 twin. The
candidate list, order and `--max-candidates` quota are unchanged.

## Changes since the previous dist build (H-52/H-34, `82ee3bd`)

- **H-53:** a tight `--max-memory` no longer deadlocks repair. A request above
  the budget skips the candidate with `CANDIDATE_SKIPPED_BUDGET` (exit 3)
  instead of hanging, and SIGINT / `--time-budget` are honoured while a worker
  waits for memory.
- **H-54:** a JPEG whose entropy data ends on a byte boundary and is followed
  by one junk byte before `FF D9` is no longer verified: it keeps the H-48
  suspect/partial/80 verdict instead of H-52's verified/decoded/100.
- **H-55:** hostile E01 tables open in log time. Section/chunk limits are
  checked before allocation, the chunk table charges `--max-memory`, opening
  counts against `--time-budget`, and `scan` / `info` gain
  `--max-container-sections`; `info` gains `--max-memory`.
- **H-58:** temporary outputs, `SHA256SUMS` and the JSON report use
  `O_CREAT|O_EXCL` with an unpredictable suffix, so a planted symlink cannot
  be followed. A group/world-writable output directory emits the non-fatal
  `OUTPUT_DIR_INSECURE` warning and the run continues.
- **H-57:** an output write failure keeps every file already published, still
  writes the manifest best-effort and the JSON report, and exits 3 with
  `OUTPUT_WRITE_FAILED`. Exit 1 remains only when the report itself cannot be
  written.
- **H-60:** a second SIGINT no longer exits from the signal handler; the scan
  finishes the current output, removes its temporary files, writes the partial
  report and exits 130. A chunk is credited in `bytes_scanned` only when its
  header search completed.
- **H-47 guard:** a Smart PDF stays undecided while its 64-byte tail is a cut
  revision marker or cut object header, so a prefix can no longer select an
  earlier revision than the full window.
- **H-56:** on Linux, durable `--sync batch` issues one `syncfs` per batch
  before the renames and then flushes the directory, instead of syncing every
  file; `each` and non-Linux keep per-file `sync_all`. `bench_o.py` records
  `workdir_fs` and refuses durable scenarios on tmpfs/ramfs/overlay.
- **H-62:** every schema-2 report names the inflate back-end in
  `tool_info.inflate_backend`
  (`miniz_oxide 0.9.1 (flate2 1.1.11)`); a unit test pins the current decoder's
  cut on a corrupt zlib stream. The default digest is unchanged and `zlib-rs`
  remains rejected.
- **H-63:** every `FileType`, `ScanMode` and `PdfEofMode` value now has real
  `--help` text, and the docs state that the E01 chunk table and per-thread
  inflate buffers are outside `--max-memory`.
- **H-59 / H-61:** measurement infrastructure and two measured, rejected
  throughput proposals; no product behaviour changes.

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

- Date: 2026-12-11
- Host: Linux x86_64 (Kali container)
- Rust toolchain: rustc 1.100.0 (0ef1bc386 2026-11-09), pinned by
  `rust-toolchain.toml`
- Targets: `x86_64-unknown-linux-gnu`, `x86_64-pc-windows-gnu`
- Windows linker: `/usr/bin/x86_64-w64-mingw32-gcc`
- Windows strip: `/usr/bin/x86_64-w64-mingw32-strip`
- Wine: `/usr/bin/wine` (wine32 missing; the PE32+ binary runs anyway)
- Source: tracked tree at
  `e262b653aade8450e8398dc650cf6b2adfaa7dab`; `CARVEX_GIT_COMMIT` names that
  commit so a worktree with unrelated untracked/modified docs still embeds the
  shipped revision

## Build commands

```bash
# from repository root at e262b653aade with a clean tracked tree
CARVEX_GIT_COMMIT=e262b653aade cargo build --release --locked --target x86_64-unknown-linux-gnu
CARVEX_GIT_COMMIT=e262b653aade cargo build --release --locked --target x86_64-pc-windows-gnu
cp target/x86_64-unknown-linux-gnu/release/carvex dist/carvex-linux-x86_64
cp target/x86_64-pc-windows-gnu/release/carvex.exe dist/carvex-windows-x86_64.exe
strip dist/carvex-linux-x86_64
x86_64-w64-mingw32-strip dist/carvex-windows-x86_64.exe
(cd dist && sha256sum carvex-linux-x86_64 carvex-windows-x86_64.exe > SHA256SUMS)
CI=true bash scripts/check_dist.sh   # DIST OK version=0.3.1
```

## Checksums

```text
a63687cbaa5dec700900dc00587cec958e0d32ddf9731671bdcbfebf241e5136  carvex-linux-x86_64
a35157ff722d5e8fd976c24f814df0185b010e3cb275399159f62c55bc430876  carvex-windows-x86_64.exe
```

## Execution evidence

The exact files in this directory were executed before commit.

### Linux (glibc, native)

- `--version`: `carvex 0.3.1`
- `info bench/images/mixed_fat32.img`: identified FAT32 (62.0 MiB), volume
  CARVEXFAT
- `scan bench/images/mixed_fat32.img -o <tmp>/out --force --json-report
  <tmp>/report.json`: carved 20 files; report `tool_info.version=0.3.1`,
  `tool_info.commit=e262b653aade`,
  `tool_info.inflate_backend=miniz_oxide 0.9.1 (flate2 1.1.11)`
- `scan DeletedImage.e01 --mode raw --no-fs` and the raw twin both produce the
  254-file digest `6b40d71666f165cc20e02d37d4d84671470243c985890cf1d245be6ec6316c64`
  (10,543,163 bytes)
- Review repro (`scripts/review_repro.py --assert --ntfs-image
  bench/images/all-deleted_ntfs.img --fat32-image
  bench/images/all-deleted_fat32.img --xfail scripts/repro_xfail.txt`):
  **34 scenarios, 0 failures, 0 XPASS, 2 skipped** (X08 needs the RSS harness;
  X17 needs qemu-img).

### Windows (PE32+, Wine)

- `wine carvex-windows-x86_64.exe --version`: `carvex 0.3.1`
- `wine carvex-windows-x86_64.exe info
  Z:/home/kali/carvex/bench/images/mixed_fat32.img`: identified FAT32
  (62.0 MiB), volume CARVEXFAT
- `wine carvex-windows-x86_64.exe scan ... --json-report ...`: carved 20 files;
  report `tool_info.version=0.3.1`, `tool_info.commit=e262b653aade`,
  `tool_info.inflate_backend=miniz_oxide 0.9.1 (flate2 1.1.11)`

## X23 / R5 / G8 (shipped Linux glibc binary)

X23 and R5 were re-measured for this rebuild on 2026-12-11 (median of three
runs each); G8 uses `scripts/perf_gate.py`.

| Metric | Result | Target | Status |
|---|---:|---:|---|
| X23 `--threads 1` | 0.507s | - | measured |
| X23 default threads | 0.152s | <= 1.10x threads 1 | PASS (0.299x) |
| R5 (64 MiB fake JPEG headers) | 0.209s | <= 1.0s | PASS |

### G8 perf gate (`scripts/perf_gate.py --carvex dist/carvex-linux-x86_64`)

| Scenario | Median | Baseline ratio | Status |
|---|---:|---:|---|
| `s9_4m` | 0.146s | 0.374x committed baseline 0.392s | PASS |
| `rand64m` | 0.031s | 1.036x committed baseline 0.030s | PASS |

`PERF GREEN`. The `rand64m` ratio is wall-time sensitive on this host
(observed 1.04x – 1.55x over repeated runs, including desktop-session
activity); the frozen gate only fails it above the absolute scenario limit
unless it is run with `--strict`, which CI does not use.

## Not shipped

- `carvex-linux-x86_64-musl` (x86_64-unknown-linux-musl): measured from the
  0.3.1 release line; X23 default 2.452s vs 1t 1.048s (2.34x, FAIL) and R5
  5.020s (FAIL). Not included as a shipped Linux binary because R2-02 requires
  every shipped Linux binary to pass X23 and R5.
