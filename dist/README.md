# CarveX 0.3.1 prebuilt binaries

These binaries were rebuilt from current `main` after Part O (H-46 … H-51, H-48 and
H-50), build commit `d64fd4e27ce347a6eac94f3feca0a3303f313eab` (descendant of
release tag `v0.3.1` at `d5be769b93c5a9989cd53a69d7d662c10eb13996`). Both
report `carvex 0.3.1` and write `tool_info.commit = d64fd4e27ce3` in schema-2
reports.

The product-visible change since the previous dist build (H-48) is performance
only: H-50 records the maximal runs of non-zero 4 KiB pages once per discovery
task and shares them across the enabled types, so all-zero pages are not
searched three times. The candidate list, candidate order and
`--max-candidates` quota are unchanged. `--sync batch` remains the default and
`each` / `none` stay selectable. Scan output is byte-identical: the 254-file
`DeletedImage` digest is
`6b40d71666f165cc20e02d37d4d84671470243c985890cf1d245be6ec6316c64`
(10,543,163 bytes) before and after.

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

- Date: 2026-12-10
- Host: Linux x86_64 (Kali container)
- Rust toolchain: rustc 1.100.0 (0ef1bc386 2026-11-09)
- Targets: `x86_64-unknown-linux-gnu`, `x86_64-pc-windows-gnu`
- Windows linker: `/usr/bin/x86_64-w64-mingw32-gcc`
- Windows strip: `/usr/bin/x86_64-w64-mingw32-strip`
- Wine: `/usr/bin/wine` (wine32 missing; the PE32+ binary runs anyway)
- Source: `main` at `d64fd4e27ce347a6eac94f3feca0a3303f313eab`

## Build commands

```bash
# from repository root at d64fd4e (clean working tree)
cargo build --release --locked --target x86_64-unknown-linux-gnu
cargo build --release --locked --target x86_64-pc-windows-gnu
cp target/x86_64-unknown-linux-gnu/release/carvex dist/carvex-linux-x86_64
cp target/x86_64-pc-windows-gnu/release/carvex.exe dist/carvex-windows-x86_64.exe
strip dist/carvex-linux-x86_64
x86_64-w64-mingw32-strip dist/carvex-windows-x86_64.exe
(cd dist && sha256sum carvex-linux-x86_64 carvex-windows-x86_64.exe > SHA256SUMS)
CI=true bash scripts/check_dist.sh   # DIST OK version=0.3.1
```

## Checksums

```text
3c97de282704ae01d9670a9e28a868737b071370287d4c5086d745cc30085af6  carvex-linux-x86_64
7755608d4f686fd12a0bea799bd95c7d3405ce023822336d4b27a97722fd44a0  carvex-windows-x86_64.exe
```

## Execution evidence

The exact files in this directory were executed before commit.

### Linux (glibc, native)

- `--version`: `carvex 0.3.1`
- `info bench/images/mixed_fat32.img`: identified FAT32 (62.0 MiB), volume CARVEXFAT
- `scan bench/images/mixed_fat32.img -o <tmp>/out --force --json-report <tmp>/report.json`: carved 20 files; report `tool_info.version=0.3.1`, `tool_info.commit=d64fd4e27ce3`
- Review repro (`scripts/review_repro.py --assert --ntfs-image bench/images/all-deleted_ntfs.img --xfail scripts/repro_xfail.txt`):
  **34 scenarios, 0 failures, 0 XPASS, 4 skipped** (qemu-img and the
  full-FAT32 R8 arm are unavailable in this invocation).

### Windows (PE32+, Wine)

- `wine carvex-windows-x86_64.exe --version`: `carvex 0.3.1`
- `wine carvex-windows-x86_64.exe info Z:/home/kali/carvex/bench/images/mixed_fat32.img`: identified FAT32 (62.0 MiB), volume CARVEXFAT
- `wine carvex-windows-x86_64.exe scan ... --json-report ...`: carved 20 files; report `tool_info.version=0.3.1`, `tool_info.commit=d64fd4e27ce3`

## X23 / R5 / G8 (shipped Linux glibc binary)

X23 and R5 were re-measured for this rebuild on 2026-12-10 (median of three
runs each); G8 uses `scripts/perf_gate.py`.

| Metric | Result | Target | Status |
|---|---:|---:|---|
| X23 `--threads 1` | 0.549s | - | measured |
| X23 default threads | 0.156s | <= 1.10x threads 1 | PASS (0.284x) |
| R5 (64 MiB fake JPEG headers) | 0.295s | <= 1.0s | PASS |

### G8 perf gate (`scripts/perf_gate.py --carvex dist/carvex-linux-x86_64`)

| Scenario | Median | Baseline ratio | Status |
|---|---:|---:|---|
| `s9_4m` | 0.138s | 0.351x committed baseline 0.392s | PASS |
| `rand64m` | 0.031s | 1.040x committed baseline 0.030s | PASS |

`PERF GREEN`. The `rand64m` ratio is wall-time sensitive on this host
(observed 1.04x – 1.55x over repeated runs, including desktop-session
activity); the frozen gate only fails it above the absolute scenario limit
unless it is run with `--strict`, which CI does not use.

## Not shipped

- `carvex-linux-x86_64-musl` (x86_64-unknown-linux-musl): measured from the
  0.3.1 release line; X23 default 2.452s vs 1t 1.048s (2.34x, FAIL) and R5
  5.020s (FAIL). Not included as a shipped Linux binary because R2-02 requires
  every shipped Linux binary to pass X23 and R5.
