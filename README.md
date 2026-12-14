# CarveX

<div align="center">

**Filesystem-aware file carving for digital forensics.**

Recover deleted **JPEG, PNG, PDF, DOCX, XLSX, and SQLite** files from raw disks,
partition images, and forensic containers — with structural validation,
unallocated-space scanning, and reproducible evidence.

[![CI](https://github.com/logosnexus/carvex/actions/workflows/ci.yml/badge.svg)](https://github.com/logosnexus/carvex/actions/workflows/ci.yml)
[![Release](https://img.shields.io/badge/release-0.3.2-blue.svg)](https://github.com/logosnexus/carvex/releases/tag/v0.3.2)
[![License: MIT](https://img.shields.io/badge/license-MIT-yellow.svg)](LICENSE)
[![Rust 1.85+](https://img.shields.io/badge/rust-1.85%2B-orange.svg)](https://www.rust-lang.org/)

[Quick start](#quick-start) · [Installation](#installation) · [Command reference](#command-reference) · [Documentation](#documentation) · [Benchmark](#benchmark)

</div>

> **Forensic safety first.** CarveX opens evidence **read-only**. Work on a
> verified copy, record the image hash before and after analysis, and never scan
> the only copy of an exhibit.

CarveX is a Rust command-line tool for **file carving** and **deleted-file
recovery** from disk images. It combines signature-based carving
(header/footer) with structural validation, and uses FAT12/16/32, exFAT, and
NTFS allocation metadata to scan only **unallocated space** when possible. The
result is fewer false positives than raw scanning, with JSON/CSV reports that
record what was carved, how it was validated, and what was not scanned.

**Current release:** [0.3.2](CHANGELOG.md) · **MSRV:** Rust 1.85 · **License:** MIT

## Why CarveX

- **Format-aware recovery.** JPEG, PNG, PDF, DOCX, XLSX, and SQLite are parsed
  and checked, not just matched against a magic number.
- **Filesystem-aware precision.** FAT12/16/32, exFAT, and NTFS free-space maps
  keep the scan out of allocated data and reduce false positives.
- **Forensic evidence handling.** Read-only image access, SHA-256 output
  manifests, schema-2 JSON reports, explicit warnings, and meaningful exit
  codes.
- **Built for large images.** Parallel extent scanning, bounded memory/time
  budgets, resumable discovery, and partial reports for interrupted runs.
- **Reproducible claims.** The published benchmark, validation evidence, and
  decision records are in the repository and linked from this README.

## Contents

- [Features](#features)
- [Quick start](#quick-start)
- [Installation](#installation)
- [Command reference](#command-reference)
- [How it works](#how-it-works)
- [Reports and evidence integrity](#reports-and-evidence-integrity)
- [Benchmark](#benchmark)
- [CFReDS dataset](#cfreds-dataset)
- [Limitations and notes](#limitations-and-notes)
- [Documentation](#documentation)
- [Project structure](#project-structure)
- [Testing](#testing)
- [Contributing](#contributing)
- [License](#license)
- [References](#references)
- [Appendix: all `carvex scan` options](#appendix-all-carvex-scan-options)

## Features

| Area | Details |
|---|---|
| Formats | JPEG (baseline, progressive, EXIF thumbnail), PNG (all valid color types, CRC-32), PDF (xref table, incremental update, xref stream detection), DOCX/XLSX (OOXML ZIP package), SQLite 3 (page graph) |
| Filesystems | FAT12, FAT16, FAT32 (read the FAT table), exFAT (allocation bitmap), NTFS (reads `$MFT`, `$Bitmap` and `$ATTRIBUTE_LIST`), MBR/GPT, superfloppy, backup boot sectors |
| Scan modes | `auto`, `unallocated`, `raw`, `allocated` |
| Structural validation | JPEG marker/segment walk; PNG chunk walk + CRC; PDF object/xref/`startxref`/`%%EOF`; DOCX/XLSX ZIP entries, central directory and OOXML main part; SQLite header and page accounting |
| Noise resistance | Structural score threshold, minimum/maximum size, nested file removal, SHA-256 dedupe (optional) |
| Output | Filenames include the offset, JSON/CSV reports, statistics by type |
| Operation | Parallel scanning, per-extent read limits, no writes to the source image; opt-in `--save-session`/`--resume` |
| Imaging | `carvex image`: one-pass copy of a disk, E01, VHD, VMDK, split or raw source to a raw or E01 image, with an unreadable-range map |
| Review | Opt-in `--html-report`: one self-contained page with previews grouped by camera and day |

## Quick start

This is the shortest safe path for a Linux x86_64 examiner. Windows commands
and full installation details are in [Installation](#installation). A
step-by-step tutorial is in [`docs/QUICKSTART.md`](docs/QUICKSTART.md).

### 1. Install a prebuilt binary

Linux and macOS:

```bash
curl -fsSLO https://raw.githubusercontent.com/logosnexus/carvex/v0.3.2/install.sh
less install.sh
CARVEX_VERSION=0.3.2 bash install.sh
carvex --version
# carvex 0.3.2
```

The installer selects the archive for the host, verifies it against the
release `SHA256SUMS`, and writes `carvex` to `~/.local/bin` by default. On
x86_64 Linux it uses the static musl build; set `CARVEX_LIBC=gnu` for the
glibc 2.28+ build. Windows users download
`carvex-0.3.2-x86_64-pc-windows-msvc.zip` from the
[release page](https://github.com/logosnexus/carvex/releases/tag/v0.3.2). If
your platform is not covered, [build from source](#build-from-source).

### 2. Inspect the evidence image

```bash
carvex info /evidence/disk.img
```

`info` reports the filesystem, partition offset, cluster geometry, free
clusters and free extents. It never writes to the image.

Example with a test image:

```text
Image          : bench/images/all-deleted_fat32.img
Filesystem     : FAT32 (62.0 MiB)
Partition      : #1 (FAT32 LBA) at byte 1048576
Volume label   : CARVEXFAT
Geometry       : 512 B/sector x 1 sectors/cluster = 512 B/cluster
Clusters       : 124990
Free clusters  : 124982 (100.0%, 61.0 MiB)
Free extents   : 7 (largest 48.7 MiB)
```

### 3. Recover deleted files

```bash
carvex scan /evidence/disk.img \
  -o recovered \
  --manifest \
  --json-report recovered-report.json \
  --csv-report recovered-report.csv
```

The default mode is `auto`: CarveX scans `unallocated` space when a supported
filesystem (FAT12/16/32, exFAT, NTFS) is detected, otherwise it scans the whole
image with `raw`. Force a mode with `--mode unallocated`, `--mode raw` or
`--mode allocated`.

A scan without `--types` checks every supported signature: JPEG, PNG, PDF,
DOCX, XLSX and SQLite. Add `--types` to narrow the set (for example
`--types jpeg,png,pdf`). For a raw comparison scan, use `--mode raw --no-fs`.

### 4. Review and verify

- Read `recovered-report.json`: `stats`, `warnings[]`, `regions[]` and
  `files[]` describe what was scanned and what was written.
- Check `validity` and `checks[]`. A `complete` file is structurally complete;
  only `validity=verified` means the deep checks passed.
- Verify the output manifest:

  ```bash
  (cd recovered && sha256sum -c SHA256SUMS)
  ```

- Record the source image hash before and after analysis, the exact command
  line, and the `tool_info` block from the JSON report.

Next: [Installation](#installation) · [Command reference](#command-reference) ·
[Reports and evidence integrity](#reports-and-evidence-integrity).

## Installation

### Prebuilt binaries

A release publishes six archives, a Debian `amd64` package, `install.sh` and
`SHA256SUMS`. Unix archives contain `carvex`, `README.md`, `LICENSE` and
`CHANGELOG.md`; the Windows archive contains `carvex.exe` and the same
documents. No Rust toolchain is required at runtime.

| Target | Runtime requirement |
|---|---|
| `x86_64-unknown-linux-gnu` | glibc 2.28 or newer |
| `x86_64-unknown-linux-musl` | static, no libc requirement |
| `aarch64-unknown-linux-musl` | static, ARM64 Linux |
| `x86_64-pc-windows-msvc` | 64-bit Windows |
| `aarch64-apple-darwin` | macOS 11+ on Apple silicon |
| `x86_64-apple-darwin` | macOS 11+ on Intel |
| `carvex_0.3.2-1_amd64.deb` | Debian/Ubuntu amd64 |

Archive names are `carvex-0.3.2-<target>.tar.gz` (`.zip` on Windows).

#### Installer (Linux and macOS)

```bash
curl -fsSLO https://raw.githubusercontent.com/logosnexus/carvex/v0.3.2/install.sh
less install.sh
CARVEX_VERSION=0.3.2 bash install.sh
carvex --version
# carvex 0.3.2
```

The installer verifies the archive against `SHA256SUMS` and installs to
`$HOME/.local/bin`. Set `CARVEX_LIBC=gnu` on x86_64 Linux for the glibc build,
`CARVEX_INSTALL_DIR` for another destination, or
`CARVEX_VERIFY_ATTESTATION=1` to verify the GitHub build attestation with `gh`.

#### Manual download and verification

```bash
version=0.3.2
target=x86_64-unknown-linux-musl   # or x86_64-unknown-linux-gnu
archive="carvex-$version-$target.tar.gz"
base="https://github.com/logosnexus/carvex/releases/download/v$version"
curl -fsSLO "$base/$archive"
curl -fsSLO "$base/SHA256SUMS"
grep "  $archive\$" SHA256SUMS | sha256sum -c -
gh attestation verify "$archive" --repo logosnexus/carvex   # optional
tar -xzf "$archive"
sudo install -m 0755 carvex /usr/local/bin/carvex
```

On macOS, replace `sha256sum -c -` with `shasum -a 256 -c -`.

Windows PowerShell:

```powershell
$archive = "carvex-0.3.2-x86_64-pc-windows-msvc.zip"
$expected = (Select-String -Path .\SHA256SUMS -Pattern "  $archive$").Line.Split()[0]
$actual = (Get-FileHash .\$archive -Algorithm SHA256).Hash.ToLower()
if ($actual -ne $expected) { throw "checksum mismatch" }
Expand-Archive .\$archive -DestinationPath .\carvex
.\carvex\carvex.exe --version
```

#### Debian and Ubuntu

```bash
sudo apt install ./carvex_0.3.2-1_amd64.deb
carvex --version
```

The package installs `/usr/bin/carvex` and documentation under
`/usr/share/doc/carvex/`. Its binary is static and declares no runtime
dependencies.

#### gnu or musl?

The static musl archives have no host libc dependency and are the default on
Linux. The gnu archive is linked against glibc 2.28 and uses the system
allocator. Both use runtime CPU feature detection; neither is built with
`-C target-cpu=native`. The musl builds use `mimalloc` because the musl default
allocator failed the X23/R5 performance controls (see
[`dist/README.md`](dist/README.md)).

The repository also commits `dist/carvex-linux-x86_64` and
`dist/carvex-windows-x86_64.exe` as build evidence for CI. Those files are not
the release archives; the committed Linux binary is glibc-linked and requires
glibc 2.34.

### Build from source

CarveX requires Rust 1.85 or newer (MSRV). `rust-toolchain.toml` pins Rust
1.100.0 for build, test and lint; every schema-2 report records the compiler
that actually ran in `tool_info.rustc`.

```bash
git clone https://github.com/logosnexus/carvex.git
cd carvex
cargo build --release --locked
./target/release/carvex --version
```

Optional installation and verification:

```bash
cargo install --path . --locked
cargo test --all-features --locked
```

For a static Linux binary, see the musl and `cargo-zigbuild` steps in
[`docs/INSTALL.md`](docs/INSTALL.md#5-build-from-source). Python 3 is used by
the benchmark and helper scripts. `ntfs-3g` is required for the NTFS fixtures
on Linux. The full release gate is `bash scripts/gate.sh`.

### Platform notes

- **Linux x86_64:** use the static musl archive on any distribution; the gnu
  archive needs glibc 2.28 or newer.
- **Linux ARM64:** the static musl archive runs on ARM64 Linux.
- **macOS:** the archives target macOS 11 or newer. They are not code-signed or
  notarized; a browser download may need `xattr -d com.apple.quarantine`.
- **Windows x86_64:** the PE32+ archive runs on 64-bit Windows; use an elevated
  shell for raw device paths. The executable is unsigned, so SmartScreen may
  warn.
- **Other platforms:** build from source. CI also runs the test suite on macOS.

## Command reference

CarveX exposes four subcommands. Progress and human-readable scan output go to
**stderr**; **stdout** carries `--json` findings and the output of `info` and
`signatures`.

| Command | Purpose |
|---|---|
| `carvex info` | Identify filesystems and print volume/allocation statistics. |
| `carvex scan` | Carve files from an image and write reports. |
| `carvex image` | Copy a source to a raw or E01 image. |
| `carvex signatures` | List built-in signatures and validators. |

Run `carvex --help` or `carvex <command> --help` for the authoritative text of
the installed version.

### `carvex info`

```text
carvex info IMAGE [--input-format FMT] [--partition N | --offset BYTES] [--json] [--no-banner]
```

Displays the filesystem type, partition offset, cluster geometry, number of free
clusters, free extents, and BPB/boot sector information. For images with a
partition table, `info` also lists all volumes and image regions (`volumes[]`,
`regions[]` in `--json`); `--partition N` views only a specific partition.

### `carvex scan`

```text
carvex scan IMAGE -o OUT [OPTIONS]
```

A scan without `--types` checks every supported signature: JPEG, PNG, PDF,
DOCX, XLSX and SQLite. Add `--types` to narrow the set (for example
`--types jpeg,png,pdf`). The default mode is `auto`: use `unallocated` when a
supported filesystem (FAT12/16/32, exFAT, NTFS) is detected, otherwise scan the
whole image with `raw`.

Key options:

| Option | What it does |
|---|---|
| `--types` | Select signatures; default is `jpeg,png,pdf,docx,xlsx,sqlite`. |
| `--mode` | Space to scan: `auto`, `unallocated`, `raw` or `allocated`. |
| `--partition` | Select `all` volumes (default), the `largest`, or a 1-based number. |
| `--validate` | `structure` (default) or `decode` for payload-level checks. |
| `--repair` | Rebuild truncated PDF, PNG or JPEG output only with a deep proof. |
| `--min-score` | Minimum structural score (0-100) for a candidate. |
| `--fragment-recovery` | Opt in to bounded two-fragment gap carving (B-06). |
| `--metadata` | Recover deleted FAT, exFAT and NTFS directory entries. |
| `--manifest` | Write `SHA256SUMS` for the carved files. |
| `--json-report`, `--csv-report`, `--html-report` | Write machine-readable or review reports. |
| `--threads`, `--max-memory`, `--time-budget` | Bound CPU, memory and wall-clock cost. |
| `--save-session`, `--resume` | Reuse header discovery on the same image. |

The complete option table is in
[Appendix: all `carvex scan` options](#appendix-all-carvex-scan-options).

### `carvex image`

```text
carvex image SOURCE -o FILE [--map FILE] [--retries N] [--sparse] [--force]
carvex image SOURCE -o FILE.E01 [--compression none|fast|best]
             [--case-number T] [--evidence-number T] [--description T]
             [--examiner T] [--notes T]
```

`carvex image` copies a source to one raw file, or to an E01. `SOURCE` may be
anything `scan` opens (raw, split, E01, VHD, VMDK, `-` for stdin, or a device:
`/dev/sdb` on Linux, `\\.\PhysicalDrive2` or `\\.\E:` on Windows, run as
Administrator). On Windows the device's length and logical sector size (512 or
4096) come from the device, and every read is aligned to that sector (D-136);
this was cross-compiled and unit-tested against a simulated device but not yet
run against a real Windows disk. A range that cannot be read is written as
zeroes and listed with its reason in the JSON map; the SHA-256 is of the full
image. `--retries` (default 2) gives each failing sector (512 bytes, or the
device's sector size) more attempts; `--on-read-error abort` stops at the first
sector that still fails after them, and `--sparse` leaves holes for zero blocks.

The image is written to a temporary file and published at the end: nothing is
replaced without `--force`, the source can never be the destination, and an
error, `--on-read-error abort`, or a first or second SIGINT leaves no partial
image and no temporary file. A third SIGINT ends the process at once and can
leave the temporary file (`*.tmp*`, next to the destination); a partial image is
never published under the destination name. Exit status: 0 complete, 3 complete
with unreadable ranges, 4 interrupted (130 after a second SIGINT), 1 error. For
an E01 source only chunks that fail their checksum or inflate are zero-filled and
listed: an I/O error while reading a stored chunk from the segment file ends the
copy with exit 1 (the reader is shared with `scan`, which also stops). It is a
single pass with a sector retry, not a data-recovery tool: for a failing disk use
a dedicated imager such as ddrescue first. `DeletedImage.e01` (250 MiB)
converted in 1.3 s to the same SHA-256 as the raw twin made by an independent
decoder.

**E01 output (D-138).** An output named `*.E01`, or `--output-format e01`,
writes one EWF-E01 segment file in the layout EnCase and libewf use: 32 KiB
chunks (zlib, or stored with an Adler-32 when that is smaller), tables of at
most 16 375 chunks mirrored by `table2`, an MD5 in the `hash` section and, when
ranges could not be read, an `error2` section listing their sectors. The case
fields go into `header2` (UTF-16, any script) and `header` (ASCII; other
characters become `?`); they cannot contain a tab or a line break. The summary
and the map add the MD5; a source that is not whole 512-byte sectors is padded
with zeroes (`warning[IMAGE_E01_PADDED]`, and both hashes cover the padding).
`--output-format raw` keeps a raw copy under any name. Not written: several
segment files (so a FAT32 destination limits the image to 4 GiB), the SHA-1
`digest` section, EWF2 (`.Ex01`), passwords. The files are checked by a
section-by-section walk written from the libyal EWF specification and read back
by carvex's own reader; they have not yet been opened in EnCase, FTK Imager or
libewf.

### `carvex signatures`

```text
carvex signatures
```

Lists the built-in signatures and validators. It needs no image and writes no
files.

### Exit codes

Exit codes are part of the CLI contract. A partial report is written where
noted.

| Exit code | Meaning |
|---|---|
| 0 | Success, no region skipped and no work limit hit |
| 1 | Runtime error (no filesystem when required, I/O, …) |
| 2 | Syntax error (clap) |
| 3 | **Finished but incomplete** — there are "not fully scanned" warnings (see [Multi-volume scanning and warnings](#multi-volume-scanning-and-warnings) and [Limitations and notes](#limitations-and-notes)) |
| 4 | Interrupted mid-run: the first SIGINT/Ctrl-C requests a cooperative stop, a schema-2 partial report is written with `interrupted: true` and `INTERRUPTED`, and already-renamed outputs remain (H-28) |
| 130 | A second SIGINT: the run finishes its current output batch, removes its temporary files, writes the partial report and exits 130 (H-60, Q24). A **third** SIGINT exits 130 at once without a report, for a run that is blocked where no stop check can run (a hung mount or pipe, a stalled flush); `*.tmp*` files may remain (D-122) |

A stop that lands while the image is still **opening** (a very large E01 is the usual case; `--time-budget` counts the open) has scanned nothing, so it writes **no report**: the run exits with the status of the stop (130 after a second SIGINT, 4 after one, 3 when the budget expired) and a stderr line says so (L8, D-125). Only the E01 reader polls for a stop while opening; the other containers and a stdin spool open to the end (the third-SIGINT escape of D-122 still applies).

### Terminal output

On a terminal `carvex scan` shows a banner (so do `info` and `image`, D-138), a run-configuration block,
timestamped log lines (UTC), one live status line (bytes, percent, rate, ETA,
candidates), a `[+]` line for each carved file under a column header, a
results table by file type and a footer ending with `ending @ HH:MM:SS`.
Everything meant for people goes to **stderr**; **stdout** stays free for
`--json` (one JSON object per finding) and for `info` and `signatures`. In a
pipe or a file there is no banner, colour or status line, and the layout stays
the plain one that scripts read. `--color auto|always|never`, `--no-color` (and
`NO_COLOR`), `--no-banner`, `-q`, `-v`/`-vv`, `--debug` and `--log-file PATH`
change what is shown; none of them changes what is carved, the reports or the
exit status. A run stopped by Ctrl+C (exit 4) still prints its partial summary.

The banner is a carving window drawn with block characters on a terminal that
is known to draw them (a UTF-8 locale on Linux and macOS; Windows Terminal,
VS Code, ConEmu and Git Bash on Windows) and 59 columns or wider. Every other
terminal, including `cmd.exe` and PowerShell in a classic console, a `C`
locale and a pipe, gets an ASCII banner; only the banner is ever non-ASCII, and
`--no-banner` removes it if the automatic choice does not suit your console.
The layout, colours, log levels, flags and both banners are described in
[`docs/UI.md`](docs/UI.md) (D-126, D-134).

### Evidence image sources

`IMAGE` may be a raw image, concatenated raw segments (`.001`, `.002`, …), a
classic EWF-E01 segment set (`.E01`, `.E02`, …), a fixed or dynamic VHD, a VMDK
descriptor with flat or sparse extents, or `-` for stdin. Auto-detection uses
magic bytes and segment naming; pass `--input-format raw|split|e01|vhd|vmdk` to
force a container. Stdin is spooled to a temporary file because the scanner
needs random access; the spool is removed when the command exits.

Recognized EWF2/Ex01, Lx01, LVF/L01, differencing VHD, ESX/COWD and compressed
streamOptimized VMDK variants are rejected with an explicit error rather than
returning partial data. Encrypted E01 is not supported; there is no decryption,
and no claim is made that every encrypted variant is detected before parsing.
E01 segment discovery follows the EWF naming (D-139): `.E01` to `.E99`, then
`.EAA` ... `.EZZ`, `.FAA` ... `.ZZZ` (14 971 segments), from any segment of
the set, with at most 64 segment files open at once. Before reading, the set
must be whole and from one acquisition (D-140): header numbers match the names
and run from 1, `done` ends the set, and set identifiers agree; a missing or
foreign segment is reported by name. The dynamic VHD reader uses the block allocation table
but not the per-sector presence bitmap. Ordinary raw images keep the unchanged
`RawFile` path, so the frozen benchmark behavior is unaffected.

### Examples

Scan the whole image, including allocated space, for comparison:

```bash
carvex scan disk.img -o out-raw --mode raw --no-fs
```

Scan only allocated space:

```bash
carvex scan disk.img -o out-allocated --mode allocated --complete-only
```

Select partition 2 and repair truncated files:

```bash
carvex scan disk.img -o out --partition 2 --repair
```

Scanning all volumes and gaps is the default behavior; the command below only
states intent explicitly (equivalent to omitting the flag):

```bash
carvex scan multi.img -o out --partition all --include-gaps
```

Restore 0.1.0 results (largest volume only, skip gaps, exit 3 with warnings):

```bash
carvex scan multi.img -o out --partition largest --no-gaps
```

Keep images embedded in PDFs (by default CarveX removes them to avoid duplicate output):

```bash
carvex scan disk.img -o out --keep-nested
```

List signatures and validators:

```bash
carvex signatures
```

## How it works

### 1. Filesystem detection and unallocated space

- **FAT32:** read the BPB and FAT table, mark clusters with entry `0` as free, and merge consecutive free clusters into physical extents. FAT32 uses only the first FAT copy; bad clusters (`0x0FFFFFF7`) are skipped.
- **NTFS:** read the boot sector, MFT record 0, and the `$MFT` runlist, apply update sequence fixups, read record 6 (`$Bitmap`), then take clusters with bit `0` as free space.
- **Partitioning:** try superfloppy at offset 0; if not present, read the MBR (and GPT if there is a protective MBR). By default, select all supported volumes (FAT12/16/32, exFAT, NTFS) plus all gaps; use `--partition largest|all|N`, `--no-gaps`, or `--offset` to change the selection. Volumes/gaps that are not scanned (when the user deliberately skips them) are always reported (`volumes[]`, `regions[]`, `warnings[]`) rather than silently omitted.
- `--mode raw` ignores the filesystem and scans the whole image; `--mode allocated` scans the complement of free extents.

### 2. Parallel scanning

The image is split into tasks by `--chunk-size`, with each task reading an extra 16 boundary bytes so no header straddling a boundary is missed. `memchr::memmem` searches each chunk for the header of every enabled signature; results are merged, sorted by offset, and duplicate candidates are removed.

Each candidate is bounded by the **end of the extent** containing it, so CarveX does not read into another allocated region. This is the core difference from a raw-scanning carver.

### 3. Structural validation and scoring

| Format | Checks | Score |
|---|---|---|
| JPEG | Walk markers/segments in order; confirm SOF, dimensions, SOS, entropy data, EOI; handle marker stuffing, restart markers, multi-scan progressive; ignore fake EOI inside EXIF thumbnails | 100 if complete; 60 if SOF+SOS present but truncated; lower if structure is missing |
| PNG | Walk each chunk; require IHDR first, check bit depth/color type, PLTE for indexed images, IDAT, IEND; compute CRC-32 for each chunk | 100 minus 15 per bad CRC (max 45); 60 if IHDR+IDAT present but truncated |
| PDF | Check version, object headers, `/Root`, `startxref`, xref/object targets, choose a revision; do not swallow the next `%PDF-` | 50 base + 10 per object + 20 for a valid startxref + 10 for `/Root` + 10 for xref in the chosen revision |
| DOCX / XLSX (D-137, default since D-141) | Walk the ZIP local entries in order (data descriptors included), then the central directory and end record; reject an entry that is not the first of its archive, encryption, ZIP64 and methods other than stored/deflate; tell Word from Excel by the main part in `[Content_Types].xml` (folder names as a fallback). `--validate decode` inflates every entry and checks its CRC-32 and size | 100 if complete, minus 15 per directory mismatch; 50 if truncated but classified, 20 if only folder names say which kind |
| SQLite (D-137, default since D-141) | Check the 100-byte header (page size, versions, payload fractions, a trustworthy in-header page count); the length is page size × page count. `--validate decode` walks every b-tree, overflow chain, freelist and pointer-map page, requires each page to be used exactly once, record sizes to match and rowids to be in order; row values are not checked (run `PRAGMA integrity_check`) | 100 if complete; 60 if truncated (whole pages only) |

Candidates scoring below `--min-score` are discarded. This eliminates most accidental `FF D8 FF` or `%PDF-` sequences in free space. With `--repair`, the default judges a deep-validated repair on the repaired bytes, so small truncated PNGs that score 40 before repair can be recovered without lowering `--min-score` (§9 Q13 / D-79). `--no-repair-rescore` restores the legacy carved-prefix gate; `--repair-rescore` is accepted as a compatibility no-op. If no repair validates, the original score is used.

### 4. Footer selection and truncated-file repair

- JPEG: the real EOI after walking through entropy data, not the thumbnail's EOI.
- PNG: an IEND chunk with length 0 and a correct CRC.
- PDF: the nearest `%%EOF` whose `startxref` points to an xref/object; `smart` prefers the last valid revision among the footers that follow one another: a `%%EOF` that comes after 64 or more bytes which are no revision (D-127) is not part of the document, so the result does not depend on how much of the image was read. For PDFs with multiple revisions, `--pdf-eof first/last` allows changing the strategy (`first` and `last` keep their literal meaning).

When `--repair` is enabled, CarveX attempts one of three bounded rebuilds:

- **PDF:** rebuild a classic xref table and trailer from the surviving objects,
  including a resolvable `/Root`/catalog, and append `%%EOF`. A repaired PDF must
  still resolve at least one readable page when its page tree declares pages; a
  cut that removes the page object stays `partial` (H-04 R2). Documents that
  declare `/Count 0` claim no page and are unchanged.
- **PNG (non-interlaced):** inflate the readable IDAT prefix, keep the complete
  scanlines, rewrite the IHDR height, re-deflate the retained rows and append a
  real IEND chunk.
- **JPEG (baseline sequential, interleaved, no restart interval):** Huffman-decode
  the entropy data MCU by MCU, keep the complete MCU rows, patch the SOF height
  and append EOI.

No pixel is invented: crop repairs are shorter than the original and contain
only rows recovered from the carved prefix. Interlaced PNG, progressive or
non-interleaved JPEG and restart-interval JPEG stay `partial`. A result is marked
`repaired` only if the deep validator passes in both `--validate structure` and
`--validate decode` mode; `Unverified` is not accepted. Otherwise the carved
bytes are written unchanged with `status=truncated`, `validity=partial` and the
note `repair attempted, not validated`. A successful repair records
`sha256_original` (the bytes read from the image) and `sha256_output` alongside
`sha256` (the bytes written). Crops also report `repair_validated`,
`recovered_rows`, `total_rows`, `recovered_fraction` and the note `repair cropped
to N of M rows`; they never count as byte-exact recoveries. The official
benchmark does **not** enable this option.

### 5. Nested file removal

A complete PDF may contain embedded JPEG/PNG images or PDFs. If left unhandled, the carver creates extra "fake" files for the embedded content. By default CarveX removes candidates located entirely within a larger **complete** container. Use `--keep-nested` if you need to keep them.

### Bounded fragment recovery (B-06)

`--fragment-recovery` enables an opt-in two-fragment gap-carving stage. Inside a
detected volume (tested on FAT32 and NTFS) it joins a header fragment to a later
cluster-aligned tail fragment. A contiguous, gap-free carve is left alone; a
truncated carve, a carve with filler inside it, or a PDF carve containing more
than one footer is probed with the deep validator. Supported gap classes are
**filler** (all-zero bytes, at most eight distinct byte values, or a repeated
byte pattern with period ≤ 32) and **an embedded file header** at the gap
start; random/high-entropy gaps are deliberately not joined. Joins with the
best-explained gaps are tried first, and a stitch is written only when its
authoritative `validity` is `verified` (the earlier lexical PDF exception is no
longer accepted here). This is a precision-over-recall decision (D-71): a
random gap can leave the file unrecovered, but no stitch is accepted without a
deep decode proof.

H-30 adds one bounded exception only when **both** `--fragment-recovery` and
`--validate decode` are present: a PNG head split inside a chunk may be joined
when the chunk CRC-32 matches a suffix at the candidate tail. With
`--fragment-recovery` alone, PNG chunk-CRC gaps are not joined. CRC matching is
only a candidate oracle; deep decode validation still decides validity. A unique
stitch gains `join` provenance and stays `verified`; multiple deep-validated
geometries are emitted once as `suspect` with `join_alternatives[]`. Schema 1
strips both fields and CSV columns are unchanged.

`--max-frag-candidates` is the authoritative budget: each head probe and each
join attempt consumes one work unit, and reaching it emits
`FRAGMENT_CANDIDATE_LIMIT` and exits 3 deterministically. `--frag-time-limit` is
only a wall-clock safety net; reaching it emits `FRAGMENT_TIME_LIMIT`, sets
`nondeterministic_stop: true` and also exits 3. Both conditions write a partial
report. Successful records use `source="bgc"` and report `fragments[]`,
`checks`, `confidence` and the additive `alternatives` count (JSON and CSV);
these JSON fields are omitted when the stage is disabled. Limits without
`--fragment-recovery` are a runtime error.

The D1-style development profile in `bench/results/d1_fragment_profile.json`
measured exact recall 4/6 = 66.7% (Wilson 95% [30.0%; 90.3%]), splice rate
0/4 = 0% (Wilson 95% [0%; 49.0%]), and junk-FP 0/24 = 0% (Wilson 95%
[0%; 13.8%]); the X15 realistic fixture uses supported filler gaps, recalled
3/3 files, and `--threads 1` produced identical outputs. The generated H-17
gap matrix in `bench/results/h17_gap_matrix.json` records exact recall, Wilson
intervals, splice count and wall time separately for zero-filled, random and
embedded-header gaps. The stage is not a runlist/metadata reassembler, supports
at most two fragments, remains opt-in, and is excluded from the published
benchmark figures.

### Filesystem support (D-128, the default since D-133)

`info` and `scan` read FAT12, FAT16, FAT32, exFAT and NTFS volumes, bare or
inside an MBR/GPT, and in `auto` mode scan only their unallocated space.
`--metadata` adds the names, sizes and times of the deleted entries (exFAT from
the deleted entry set, FAT12/16 from the fixed root directory and the
subdirectories, NTFS from `$MFT` including files whose runs sit in
`$ATTRIBUTE_LIST` extension records). When sector 0 of a volume is wiped, the
copy the format wrote identifies it (`FS_BOOT_BACKUP_USED`: FAT32 sector 6,
exFAT sector 12, NTFS the last sector). A FAT12/16 boot sector is accepted only
when the first FAT entry holds a media descriptor; a volume that fails this is
scanned raw, as before. An exFAT `NoFatChain` file is exact; one that had a FAT
chain is carved as contiguous and marked as an assumption. Verified against
`mkfs.fat` volumes, `fsck.exfat`, `dump.exfat` and one real ntfs-3g volume, not
against volumes written by other implementations. The orphan-MFT and
orphan-directory scans are not implemented.

What changed for an existing user: a FAT12, FAT16 or exFAT volume that earlier
releases scanned raw (exit 3, `FS_DETECTION_FAILED`, live files included) is
now scanned like FAT32 and NTFS (`unallocated`, exit 0, deleted files only);
`--mode raw` scans everything as before and `--no-fs` skips detection. NTFS
`--metadata` no longer marks ordinary non-resident files
`unsupported_mft_feature` / `parent_sequence_mismatch` (that was a defect: 30 of
30 and 20 of 20 files on the benchmark images).

### Opt-in extras (D-129 to D-132)

Each of these writes an extra file or does extra work, so each stays behind its
own flag or command; none changes a default run.

- **`--html-report FILE`** writes one self-contained page after the other
  reports: no script, no network access, previews embedded, text from the image
  escaped, photos grouped by EXIF camera and capture day. JPEG and PNG get
  previews; PDFs, CMYK JPEGs and interlaced PNGs get a placeholder. It is a
  viewer, not a selection tool.
- **`--save-session FILE` / `--resume FILE`** keep the result of header
  discovery, the stage that reads the whole planned image, so that a later scan
  of the same image with other second-stage options (`--min-score`,
  `--validate decode`, `--repair`, `--min-size`, a subset of `--types`) skips
  it. A session is accepted only for the same tool version, image fingerprint and
  discovery settings, and only if each candidate still starts with the bytes
  recorded for it. A resumed run says `SESSION_RESUMED`; a discovery that was cut
  short is not saved (`SESSION_NOT_SAVED`, exit 3). A 1 GiB image went from
  0.65 s to 0.06 s with identical `files[]`; there is no resume from the middle of
  an interrupted discovery.
- **`--max-fragments N`** (2 to 8; needs `--fragment-recovery`, and above 2
  `--validate decode`) lets the PNG chunk-CRC oracle of B-06 chain three to
  eight pieces. On the synthetic corpus three pieces go from 0 to 10 of 16 exact
  and four from 0 to 9 of 16 (16 of 16 each when IDAT chunks are 8 KiB), with no
  wrong stitch; a chunk cut twice, a backward order or duplicated pieces are not
  recovered, and an ambiguous chain writes nothing. JPEG multi-fragment assembly
  is not implemented. It stays at 2 by default: its evidence comes only from our
  own corpus builder (D-133 lists what would promote it).

### Multi-volume scanning and warnings

For images with a partition table, CarveX does not skip any volume or image region without reporting it (behavior introduced in 0.2.0, A-07):

- By default (A-07 step 2), scan the free space of **all** supported volumes (FAT12/16/32, exFAT, NTFS) and raw-scan every gap/unsupported partition; no region is skipped, so exit 0.
- To restore the historical 0.1.0 behavior, use `--partition largest --no-gaps`: every unscanned volume/gap is reported with a **coded warning** on stderr and in `warnings[]` (`VOLUME_NOT_SCANNED`, `GAP_NOT_SCANNED`, `VOLUME_UNSUPPORTED`, `FS_DETECTION_FAILED`, `IMAGE_MODIFIED`), and the program exits 3.
- A recognised but unparsable partition always emits `VOLUME_PARSE_FAILED` with its index, byte offset and underlying reason, even when another volume parses. The scan exits 3 but is not aborted (H-26).
- To skip only gaps but still scan all volumes: `--no-gaps` (can be used with `--partition all`). `--include-gaps` remains accepted for compatibility with old scripts.
- Report schema 2 always lists `volumes[]` in full (which volumes were/were not scanned) and `regions[]` (`free`/`allocated`/`gap`/`unsupported`/`mixed` with a `scanned` flag). Each region also carries `may_contain_allocated`; it is true for an `unsupported` fallback region where a filesystem parse failed, so readers know raw carving mixes allocated and deleted bytes (H-26).
- `regions[]` is a coverage map built from the extents the scanner actually reads: real merged free extents, the allocated complement, gaps and unsupported partitions. Rows are sorted, disjoint and cover the whole image; scanned rows sum exactly to `bytes_scanned`. Each row adds `extent_id` and `summarized`, and `info --json` uses the same free-extent map (H-27). `--max-regions` summarises adjacent rows with the same `scanned` state without changing coverage or totals.

## Reports and evidence integrity

Every carved output is streamed from the read-only source and verified by
SHA-256 before it is renamed into place. The JSON report records the command
line, tool version and commit, effective options, coverage, warnings and
per-file validation.

Files are named in the form:

```text
00001_jpg_00000000001f8800.jpg
```

consisting of a sequence number, type, absolute offset in hex, and extension. Sequence numbers may have gaps after nested files are removed; this is normal.

The JSON report (schema 2, default) has these main fields:

- `schema_version`, `tool`, `tool_info` (version, commit, rustc, inflate_backend), `argv`, `options` (all effective parameters), `case_id`, `examiner`, `started_at`/`started_at_unix`;
- `image`, `image_size`, `filesystem`, `mode`, `duration_ms`, `throughput_mib_s`;
- `input`: legacy `size`/`size_after` plus additive schema-2 `logical_size`,
  `logical_size_after`, `physical_size`, `physical_size_after`, resolved
  `format`, and backing `files[]` (`path`, `size`, `modified_unix`). `unchanged`
  is a boolean for disk-backed images and `null` for stdin;
- `stats`: candidate count, carved file count, filtering reasons, extent count, bytes scanned;
- `volumes[]` and `regions[]`: every detected volume/partition/gap as a disjoint full-image coverage map, with `scanned`, the additive `may_contain_allocated` flag (A-07/H-26) and the additive `extent_id`/`summarized` fields (H-27);
- `warnings[]`: a list of `{code, message}`; `*_NOT_SCANNED`-style codes correspond to exit code 3, `READ_ABORTED` accompanies an exit-1 partial report, and `INTERRUPTED` accompanies an exit-4 cooperative stop (H-28);
- `interrupted`: additive schema-2 boolean, true when SIGINT/Ctrl-C requested the stop; removed by `--report-schema 1` (H-28);
- `unreadable_regions[]`: `{offset, len, reason}` for each failed source range (H-22);
- `files[]`: `seq`, `type`, `offset`, `size`, `carved_size`, `sha256`, `status` (`complete`/`truncated`/`repaired`), `score`, `width`, `height`, `notes`, `path`, `validation`, `validity`, `checks[]`, and repair fields after a validated repair: `sha256_original`, `sha256_output`, `repair_validated`, and (for PNG/JPEG crops) `recovered_rows`, `total_rows`, `recovered_fraction`.

`--report-schema 1` emits the legacy 0.1.0 format (omitting v2 fields, including all repair fields). The published JSON Schema is at [`docs/report.schema.json`](docs/report.schema.json).

The CSV report has one row per file, suitable for import into a spreadsheet.

### Output manifest

With `--manifest`, `OUT/SHA256SUMS` lists each carved file with its SHA-256 and
a comment line carrying the authoritative validity label. Verify the outputs
from inside the output directory:

```bash
(cd OUT && sha256sum -c SHA256SUMS)
```

### Partial runs

A run that finishes with exit code 3 is incomplete, not failed: the JSON report
and any carved files remain, and `warnings[]` names each region or limit that
was not fully processed. Check `warnings[]`, `regions[]` and `stats` before
relying on the output of an incomplete run.

## Benchmark

### Setup

- **Corpus:** 30 synthetic files (10 JPEG, 10 PNG, 10 PDF) with realistic variants: baseline/progressive/EXIF, grayscale/RGBA/palette/interlaced, multi-page/incremental-update/scanned PDFs.
- **Test images:** four 64 MiB images, MBR, partition starting at 1 MiB:
  - `all-deleted_fat32`, `all-deleted_ntfs`: 30/30 files deleted;
  - `mixed_fat32`, `mixed_ntfs`: 20 files deleted, 10 kept.
- **Comparison tools:** Foremost 1.5.7, Scalpel 1.60, PhotoRec 7.2.
- **Repetitions:** 3 runs per configuration; times are medians, measured on a 4-CPU machine with a warm cache.
- **CarveX configuration:** `--min-score 50`, no `--repair`, `unallocated` and `raw` scans; other tools scan the whole image.

### Metric definitions

- **Exact:** the recovered file's SHA-256 matches the original file exactly.
- **Usable:** drop the bytes after the true footer (final JPEG EOI, PNG IEND, final PDF `%%EOF`) and then compare SHA-256. This is fair to tools that append NUL/newline bytes.
- **TP/FP/FN:** matched one-to-one; each original file counts as at most one TP. Surplus duplicates, recovered non-deleted files, and extraneous output are all FPs. An unmatched original file is an FN.

### Pooled results (4 images, 100 deleted files)

> **Data source:** the tables below come from the **0.1.0** benchmark run
> (`bench/results/final/results.json`, frozen — see `docs/DECISIONS.md`
> D-16). The 0.2.0 carving behavior was verified byte-for-byte against the
> published ground truth on all 4 images (100/100 files matching SHA-256);
> the 0.2.0 improvements are additive (report/CLI), so the old figures remain valid.

**Usable:**

| Tool | Space | Out | TP | FP | FN | Precision | Recall | F1 |
|---|---|---:|---:|---:|---:|---:|---:|---:|
| CarveX | unallocated | 100 | 100 | 0 | 0 | 100.00% | 100.00% | 100.00% |
| CarveX | raw | 120 | 100 | 20 | 0 | 83.33% | 100.00% | 90.91% |
| Foremost | raw | 156 | 94 | 62 | 6 | 60.26% | 94.00% | 73.44% |
| Scalpel | raw | 166 | 92 | 74 | 8 | 55.42% | 92.00% | 69.17% |
| PhotoRec | raw | 114 | 94 | 20 | 6 | 82.46% | 94.00% | 87.85% |

**Exact:**

| Tool | Space | TP | FP | FN | Precision | Recall | F1 |
|---|---|---:|---:|---:|---:|---:|---:|
| CarveX | unallocated | 100 | 0 | 0 | 100.00% | 100.00% | 100.00% |
| CarveX | raw | 100 | 20 | 0 | 83.33% | 100.00% | 90.91% |
| Foremost | raw | 78 | 78 | 22 | 50.00% | 78.00% | 60.94% |
| Scalpel | raw | 78 | 88 | 22 | 46.99% | 78.00% | 58.65% |
| PhotoRec | raw | 94 | 20 | 6 | 82.46% | 94.00% | 87.85% |

**Pooled time (256 MiB of images; median of 3 repetitions per image, then summed across 4 images):**

| Tool | Total time (s) | Image throughput (MiB/s) |
|---|---:|---:|
| CarveX unallocated | 0.443 | 577.3 |
| CarveX raw | 0.535 | 478.8 |
| Foremost | 1.500 | 170.7 |
| Scalpel | 1.896 | 135.0 |
| PhotoRec | 1.539 | 166.4 |

### Key observations

- On this corpus, CarveX `unallocated` achieves **100/100 exact (0 FP)** on all 4 images, including the mixed images — this is 100 scoring points on 30 unique files (30 × 4 contexts); the 95% Wilson confidence interval for 100/100 is [96.3%; 100%] and for 30/30 is [88.6%; 100%], valid only under these corpus conditions (contiguous files, clean free space). Scanning only free clusters completely eliminates the 20 kept files.
- CarveX `raw` still achieves 100% recall but produces exactly 20 FPs, corresponding to the 20 kept files in the two mixed images. This is quantitative evidence of the benefit of the filesystem-aware approach.
- Foremost and Scalpel have high usable recall but many FPs and drop sharply on exact. For PDFs, the exact-vs-usable gap is due to padding bytes after `%%EOF`; the `unknown_fp` portion (44 for Foremost, 54 for Scalpel — re-verified by re-running the commands) is mainly **JPEGs embedded in the corpus PDFs** and thumbnail sub-spans, not accidental footer errors (`docs/REPORT.md §6.2`).
- PhotoRec produces no extraneous FPs on this corpus but misses 6 usable files; it also recovers the 20 kept files in the mixed images.
- The generated timing table above is the only speed claim: it records the measured runs for this small corpus and does not establish a general speed advantage. No unsourced cross-tool speed statement is made.

> This is a benchmark on a **small, synthetic corpus**. It should not be extrapolated into a 100% guarantee for every real-world disk image. Full per-image results are at [`bench/results/final/BENCHMARK.md`](bench/results/final/BENCHMARK.md).

### Reproducing the benchmark

```bash
# 1. Create the corpus (no root required)
python3 bench/make_corpus.py

# 2. Create FAT32/NTFS images (root required for loop-mount)
sudo python3 bench/make_images.py --carvex target/release/carvex --force

# 3. Run 5 configurations × 4 images × 3 repetitions into a fresh directory
#    bench/results/final is frozen; do not overwrite it.
python3 bench/run_benchmark.py --reps 3 --out bench/results/new-run
```

Required tools: `foremost`, `scalpel`, `photorec` (the `testdisk` package), `parted`, `mkfs.vfat`, `mkntfs`, `7z` (optional for CFReDS).

## CFReDS dataset

CarveX can scan DD images from the **NIST CFReDS Data Leakage Case**. The lightest option is **RM#2 — FAT32, 4 GB DD image**:

```text
https://cfreds-archive.nist.gov/data_leakage_case/images/rm%232/cfreds_2015_data_leakage_rm%232.7z
```

The download, hash verification, extraction, and CarveX run procedure is described in [`docs/CFREDS.md`](docs/CFREDS.md). A helper script is available:

```bash
./scripts/fetch_cfreds.sh
```

The CFReDS trial used a raw/DD image. CarveX now also reads classic E01
segments directly (`--input-format e01`); EWF2/Ex01, encrypted E01 and L01 are
not supported, so those still require conversion with another forensic tool.

**Trial run results on RM#2** (2026-11-17, CarveX 0.1.0):

- Both the archive and the DD image match the SHA-1/MD5 values published by NIST; the SHA-256 is recorded in [`docs/CFREDS.md`](docs/CFREDS.md).
- The image is 3.73 GiB long and contains one quick-formatted 1 GiB FAT32 partition (label `NO NAME`, 261,119/261,120 free clusters).
- `unallocated` scan of 1,020 MiB: 318 files (113 JPEG, 205 PNG), 73 candidates rejected, 38 nested objects blocked, 1.6 s.
- `raw` scan of the whole 3.73 GiB image: the same 318 files in 3.4 s; output identical to unallocated mode.
- 318/318 files are reported `complete`; a historical Pillow check only confirms that the files were structurally parsed, not verified (see `validity`) — Pillow's `Image.verify()` does not decode pixels. The 276 unique SHA-256 values (42 duplicate pairs) are unchanged published figures.
- At least 178/318 files are media embedded in `word/media/` or `ppt/media/` of DOCX/PPTX, not standalone deleted images. There are no PDFs. Since there is no ground truth, this is a structural verification rather than a precision/recall measurement.

## Limitations and notes

1. **FAT12/16/32, exFAT and NTFS.** ext4, APFS, and HFS+ are not supported; when encountering them (or a volume carvex cannot parse), the scan falls back to raw with `FS_DETECTION_FAILED`, or use `--mode raw`. The FAT12/16 and exFAT readers were verified against `mkfs.fat`, `fsck.exfat` and our own writers, not against volumes from other implementations.
2. **No reliance on directory entries by default.** CarveX does not use original filenames, sizes, or paths from the MFT/directory to select or name output; output names are only a sequence number + offset. The opt-in `--metadata` pass reads deleted directory entries and reports their recovered names, sizes and times, but never uses them for output paths.
3. **Fragmented files.** By default the carver relies on header/footer and extent bounds; a fragmented file may be truncated, structurally wrong, or skipped. The opt-in `--fragment-recovery` stage now has a measured D1-style development profile: exact recall 4/6 (66.7%, Wilson 95% [30.0%, 90.3%]), splice rate 0/4 (Wilson 95% [0%, 49.0%]) and junk false-positive rate 0/24 (Wilson 95% [0%, 13.8%]); the larger X15 control recalled 3/3 files. It is not a runlist/metadata reassembler, only two fragments are joined (PNG only, up to eight with `--max-fragments`), and the frozen published benchmark excludes it.
4. **Limited payload decoding.** By default, JPEG is checked for marker structure, PNG for chunk CRCs, and PDF structurally rather than by rendering. A PNG chunk-CRC mismatch is now an integrity failure: the file is still written with its unchanged score, but `validation=partial`, `validity=suspect` and a `chunk_crc` check name the chunk and offset. Decode mode recomputes every CRC and sets `validated_bytes` to the contiguous prefix ending at the last good chunk. `--validate decode` and B-06 stitches invoke the deep validator. PNG inflation streams IDAT through a fixed buffer and downgrades a declared image above `--max-decode-bytes` (default 256 MiB) to `partial` before inflating; JPEG and PDF decoder internals are not fully instrumented. A byte-aligned baseline JPEG tail swap between files with identical headers can still pass every implemented check and receive `validity=verified`; the measured residual rate is disclosed in `docs/baseline/jpeg_splice_v0.2.0.txt`. PDF decode mode now verifies bounded xref/trailer/catalog structure and stream lengths, but unsupported or budget-limited checks are `unverified`/`structural`, and no PDF rendering or content verification is performed. A verified PDF row carries `validity_reason=decoded_object_graph`; only the chosen revision contributes the xref score.
5. **Complex PDFs.** Encrypted PDFs, PDFs with severe structural errors, or fake `%%EOF` inside a stream can cause the parser to choose the wrong boundary. Try `--pdf-eof first/last` or `--keep-nested`.
6. **Noise in free space.** Unallocated space may contain multiple old versions of the same file. The benchmark uses freshly created images, so this phenomenon is not fully simulated.
7. **Performance** depends on cache, disk, and CPU count. The figures in the report are from a 4-CPU machine, 64 MiB images, and a warm cache.
8. **Windows coverage is CI-level.** The PE binary is built and exercised by CI on a `windows-latest` runner, but raw-device paths and console behavior on real Windows hardware have not been validated by the authors.
9. **Fixture-level container coverage.** The B-04 readers were verified with generated images, not `ewfacquire`/`ewfexport` output. The dynamic VHD reader uses the block allocation table but does not interpret the per-sector presence bitmap inside an allocated block.
10. **Resource-budget scope.** `--max-memory` bounds concurrent carve, B-06 join and write buffers, not total process RSS: the per-thread inflate buffers (at most 1 MiB each) and allocator/page-table overhead are outside it. The E01 chunk table (about 48 bytes per chunk) is not part of that pool but is checked against `--max-memory` when the image is opened, so an acquisition above roughly 700 GiB at 32 KiB chunks needs a larger `--max-memory` (D-118). A `--repair` whose rebuilt file would exceed `--max-memory` is not attempted: the file is carved unrepaired with a `repair reason:` note (D-120). `--max-candidates`, `--max-work-per-candidate` and `--max-output` are deterministic work-unit limits; `--time-budget` is a wall-clock safety net and flags its partial report as `nondeterministic_stop: true`. All four emit coded warnings and exit 3 on excess. Carved bytes are re-read from the read-only source and verified by SHA-256 before an output is renamed into place. Decode validation has its own `--max-validator-memory` bound and streams PNG inflation; JPEG/PDF decoder internals are not fully instrumented.
11. **Panic containment.** A panic in one candidate's analysis/validation or one B-06 join attempt is recorded as an `internal_errors[]` entry (offset, type, message), counted in `stats.internal_errors`, reported by `CANDIDATE_PANIC` and exits 3; other candidates continue. A panic while opening a container becomes a typed error. Profiles keep `panic = "unwind"` so containment can work. This is defence in depth, not a substitute for parser tests, and no fuzzing claim is made here.

## Documentation

The documentation hub is [`docs/README.md`](docs/README.md). It follows the
[Diátaxis](https://diataxis.fr/) model: tutorials teach, how-to guides solve a
task, reference describes the system, and explanation provides context. The
canonical, versioned source is <https://github.com/logosnexus/carvex>.

| Document | What it covers |
|---|---|
| [Installation](docs/INSTALL.md) | Prebuilt binaries, checksums, source build and platform notes. |
| [Quick start](docs/QUICKSTART.md) | A safe first recovery, step by step. |
| [Architecture](docs/ARCHITECTURE.md) | Modules, invariants, parallelism and error handling. |
| [Terminal output](docs/UI.md) | Banner, status line, colours, streams and the `--json` shape. |
| [`report.schema.json`](docs/report.schema.json) | Published JSON report schema. |
| [Performance](docs/PERFORMANCE.md) | Part O throughput and memory measurement protocol. |
| [Validation evidence](docs/VALIDATION.md) | Executed commands and the artefacts that support the claims. |
| [Technical report](docs/REPORT.md) | Design, experiments and limitations. |
| [Decisions](docs/DECISIONS.md) | Why a default, format or trade-off was chosen. |
| [Benchmark protocol](docs/BENCHMARK_PROTOCOL.md) | How the published benchmark was frozen and executed. |
| [CFReDS guide](docs/CFREDS.md) | Download, verify and scan the NIST CFReDS images. |
| [Dependencies](docs/DEPENDENCIES.md) | Crates, licences and supply-chain controls. |
| [`CHANGELOG.md`](CHANGELOG.md) | Release history and behaviour changes. |
| [`CONTRIBUTING.md`](CONTRIBUTING.md) | Development workflow, tests and commit rules. |
| [`SECURITY.md`](SECURITY.md) | Vulnerability reporting and forensic responsibility. |
| [Documentation style](docs/STYLE.md) | Writing, linking and evidence conventions. |

[GitManual](https://gitmanual.com/logosnexus/carvex) renders this README and
the setup documents into an installation manual. Keep setup commands copyable
and self-contained; relative links resolve from the repository root. Detailed
engineering records live in `docs/` and are linked above rather than inlined
here.

## Project structure

```text
carvex/
├── Cargo.toml
├── src/
│   ├── main.rs              # binary entry point
│   ├── lib.rs               # library surface
│   ├── cli.rs               # clap definitions and orchestration
│   ├── cli/image_cmd.rs     # `carvex image` command
│   ├── io.rs                # ImageSource + RawFile
│   ├── image/               # raw, split, E01, VHD, VMDK, free-stream sources
│   ├── imaging.rs           # raw/E01 copy with unreadable-range map
│   ├── ewf_write.rs         # EWF-E01 writer
│   ├── session.rs           # --save-session / --resume
│   ├── html/                # --html-report (page, EXIF, thumbnails)
│   ├── scan.rs              # scanning engine, carving, filtering, reporting
│   ├── scan/interrupt.rs    # cooperative stop handling
│   ├── scan/png_chain.rs    # --max-fragments PNG chunk-CRC assembly
│   ├── report.rs            # JSON/CSV output
│   ├── ui/                  # banner, status line, tables, terminal detection
│   ├── util.rs              # image reading, extents, hashing, size parsing
│   ├── fs/                  # FAT12/16/32, exFAT, NTFS, MBR/GPT, backup sectors
│   └── signatures/          # JPEG, PNG, PDF, DOCX/XLSX, SQLite, repair
├── tests/                   # CLI contract, evidence formats, FS, budgets, recovery
├── fuzz/                    # libFuzzer targets and committed seeds
├── bench/                   # corpus, images, benchmark runner, frozen results
├── dist/                    # Linux/Windows binaries + SHA256SUMS
├── docs/                    # Diátaxis hub, architecture, report, evidence
└── scripts/                 # gates, release checks, CFReDS helper
```

### Documentation provenance (H-33)

The scan flag table in the [appendix](#appendix-all-carvex-scan-options) is
generated from `carvex scan --help` by `bench/render_docs.py --check`; numbers
in this README come from generated results, not hand-entered estimates. Review
items that were already fixed
(`--max-memory`, `--max-truncated-size`, the PNG CRC limitation,
`tests/fragment_recovery.rs` and the `validity` field) were verified by `grep`
and are recorded as `NOT-REPRODUCED` in `docs/PROGRESS.md`. Absolute
`/home/kali` paths remain in committed ground truth, logs and reports as
original-author provenance; they are not required input paths and are preserved
so the frozen artefacts and their hashes stay unchanged (see `docs/DECISIONS.md`
D-57).

## Testing

```bash
cargo test --all-features --locked
```

<!-- BEGIN GENERATED TEST COUNT -->
The current suite has 648 tests (268 unit + 2 `backup_boot` + 18 `cli_contract` + 4 `e01_exact_reads` + 6 `e01_hostile` + 14 `e01_segments` + 13 `evidence_formats` + 15 `exfat` + 15 `fat_legacy` + 11 `fragment_recovery` + 3 `free_stream` + 8 `fs_detect` + 8 `html_report` + 16 `imaging` + 6 `imaging_e01` + 2 `jpeg_frame_budget` + 1 `jpeg_unsupported_validation` + 1 `limit_defaults` + 5 `memory_budget` + 45 `metadata` + 9 `office_sqlite` + 3 `panic_containment` + 2 `pdf_interleaved_footers` + 11 `pdf_structure_validation` + 3 `pdf_window_independence` + 8 `png_chain` + 3 `png_crc_validity` + 4 `png_decode_budget` + 2 `png_validator_budget` + 7 `properties` + 2 `read_amplification` + 1 `read_amplification_small` + 3 `region_coverage` + 6 `regress_e01_safety` + 6 `regress_h44` + 7 `regress_h47` + 13 `regress_repair_images` + 5 `regress_tail_padding` + 1 `regress_task_plan` + 5 `regress_vmdk_safety` + 1 `repair_budget` + 7 `repair_validation` + 7 `scan_integration` + 10 `session` + 1 `sigint_escape` + 2 `time_budget_cli` + 32 `ui_output` + 1 `validity_model` + 3 `volume_parse_errors` + 7 `work_budgets` + 15 `write_durability`).
<!-- END GENERATED TEST COUNT -->

Run the full G0-G9 release gate with `bash scripts/gate.sh`: it also runs G7
golden hashes, G8 performance checks against committed baselines, a generated
flag-table check (G9), 70% line coverage, a 17-target fuzz smoke, all repro
controls, the benchmark smoke and the H-31 status-label reconciliation check.
CI runs the same gate plus packaged Windows execution and a musl-target
build-and-run smoke. The artefact manifest for the validation claims is
`bench/results/EVIDENCE.md`.

The suite covers, among other things:

- JPEG baseline, progressive, EXIF thumbnail, truncated data, fake headers;
- Valid PNG, bad CRC, truncated chunk, indexed PNG missing PLTE, first chunk not IHDR;
- PDF with valid xref, fake `%%EOF` in a stream, incremental revision, truncated PDF, PDF with no objects;
- Extent merge/complement utilities and size parsing;
- Byte-for-byte round-trips for split raw, E01, VHD, VMDK and stdin sources.
- Exact S12-style interleaved JPEG, PNG and PDF recovery with B-06 enabled.
- Full-image `regions[]` coverage, real free extents and exact `bytes_scanned` accounting, including `--max-regions` summarisation.
- Bounded-memory assertions for dense candidate budgets and PNG decompression,
  plus rejection of extreme dimensions and invalid filter bytes.

## Contributing

Contributions are welcome. Read [`CONTRIBUTING.md`](CONTRIBUTING.md) first; it
defines the test-first workflow, the release gate, and the rules for preserving
forensic evidence and benchmark integrity.

```bash
cargo fmt --all -- --check
cargo clippy --all-targets --all-features --locked -- -D warnings
cargo test --all-features --locked
bash scripts/gate.sh
```

Documentation changes must keep the generated blocks generated:

```bash
python3 bench/render_docs.py --check --carvex target/release/carvex
```

For a vulnerability or an unpatched security issue, follow
[`SECURITY.md`](SECURITY.md); do not open a public issue with exploit details.

## License

MIT. See [`LICENSE`](LICENSE).

## References

- NIST CFReDS — Data Leakage Case: <https://cfreds-archive.nist.gov/data_leakage_case/data-leakage-case.html>
- NIST CFReDS — Hacking Case: <https://cfreds.nist.gov/all/NIST/HackingCase>
- Foremost: <https://foremost.sourceforge.net/>
- Scalpel: <https://github.com/sleuthkit/scalpel>
- PhotoRec: <https://www.cgsecurity.org/wiki/PhotoRec>
- JPEG (ITU-T T.81), PNG (ISO/IEC 15948), PDF (ISO 32000-1), FAT32 (Microsoft FAT specification), NTFS (Linux-NTFS documentation).

## Appendix: all `carvex scan` options

This table is generated from `carvex scan --help` by `bench/render_docs.py`; do not edit it by hand. Run `python3 bench/render_docs.py --write --carvex target/release/carvex` after changing the CLI.

<!-- BEGIN GENERATED SCAN FLAG TABLE -->
| Option | Default | Meaning |
|---|---|---|
| `--input-format <INPUT_FORMAT>` | `auto` | Image container: auto, raw, split, e01, vhd, vmdk or stdin |
| `--allow-external-extents` | `off` | Allow VMDK extents outside the descriptor directory (unsafe) |
| `--on-read-error <ON_READ_ERROR>` | `zero-fill` | What to do when a byte range cannot be read (default: zero-fill) |
| `--max-stdin-bytes <MAX_STDIN_BYTES>` | `0` | Maximum bytes spooled from stdin (0 = unlimited) |
| `--vhd-sector-bitmap <VHD_SECTOR_BITMAP>` | `ignore` | Dynamic VHD sector bitmap: ignore (default) or honour (§9 Q15) |
| `--spool-dir <SPOOL_DIR>` | `off` | Directory for the stdin spool file |
| `--mode <MODE>` | `auto` | Space to scan: auto, unallocated, raw, allocated |
| `--partition <PARTITION>` | `all` | Select partitions: 'all' (default), 'largest' (historical) or a 1-based number |
| `--offset <OFFSET>` | `off` | Force the volume boot-sector offset (bytes, suffix K/M/G allowed) |
| `--include-gaps` | `on` | Scan image regions outside every supported volume (gaps and partitions without a supported filesystem); on by default |
| `--no-gaps` | `off` | Restore the historical behaviour: do not scan gaps or unsupported partitions (use with `--partition largest`) |
| `--no-fs` | `off` | Skip filesystem detection (raw scanning only) |
| `--hash-image` | `off` | Hash the complete source image (streaming, can be slow) |
| `--save-session <FILE>` | `off` | Save the header candidates found by discovery so a later run can skip it |
| `--resume <FILE>` | `off` | Skip discovery and carve the candidates saved by --save-session |
| `--types <TYPES>` | `jpeg,png,pdf,docx,xlsx,sqlite` | Comma-separated types: jpeg,jpg,png,pdf,docx,xlsx,sqlite (default: all) |
| `--validate <VALIDATE>` | `structure` | Validate structure only, or also decode the payload |
| `--min-size <MIN_SIZE>` | `256` | Minimum carved file size (bytes, suffix K/M/G allowed) |
| `--max-size <MAX_SIZE>` | `64M` | Maximum bytes to inspect after a header before giving up |
| `--min-score <MIN_SCORE>` | `50` | Minimum structural validation score (0-100) |
| `--max-truncated-size <MAX_TRUNCATED_SIZE>` | `16M` | Maximum size of a truncated file written without --repair (0 = unlimited) |
| `--pdf-eof <PDF_EOF>` | `smart` | PDF %%EOF selection strategy |
| `--align <ALIGN>` | `none` | Candidate alignment: none (historical), auto, cluster, sector |
| `--repair` | `off` | Repair truncated files only with a deep proof (PDF: xref/trailer rebuild; PNG/JPEG: crop to recovered rows); progressive JPEG and interlaced PNG stay partial |
| `--repair-rescore` | `off` | With --repair, score a deep-validated repair on the repaired bytes for --min-score; this is the default (§9 Q13 / D-79) |
| `--no-repair-rescore` | `off` | With --repair, keep the carved-prefix score for --min-score (legacy pre-Q13 behavior) |
| `--complete-only` | `off` | Only write files whose footer was found, not verified (see validity) |
| `--verified-only` | `off` | Only write files whose authoritative validity is verified |
| `--dedupe-hashes` | `off` | Drop later files with an identical SHA-256; identical B-06 joins are always collapsed (L5) |
| `--keep-nested` | `off` | Keep images/PDFs embedded inside a complete carved container |
| `--fragment-recovery` | `off` | Opt in to bounded B-06 gap carving (filler/header gaps; PNG chunk-CRC gaps) Filler is zero/low-cardinality (<=8 distinct bytes) or a repeated period <=32. PNG chunk-CRC gaps require both --fragment-recovery and --validate decode; with --fragment-recovery alone those gaps are not joined. A unique CRC match is still checked by deep decode validation; ambiguous joins are suspect |
| `--max-gap <MAX_GAP>` | `16` | Maximum gap between joined fragments, in clusters (B-06) |
| `--max-frag-candidates <MAX_FRAG_CANDIDATES>` | `1024` | Maximum candidate joins evaluated by B-06 |
| `--frag-time-limit <FRAG_TIME_LIMIT>` | `5000` | Wall-clock budget for B-06, in milliseconds |
| `--max-fragments <MAX_FRAGMENTS>` | `2` | Join a PNG of up to this many fragments, closing each break with the chunk CRC-32 (experimental; needs --fragment-recovery and --validate decode; 2 keeps B-06 as it was) |
| `--free-stream` | `off` | H-27: add a second pass over one volume's free-space stream (concatenated free extents). Only ascending-LBA fragments are recovered; allocated clusters are never read. Requires exactly one selected volume and filesystem detection |
| `--metadata` | `off` | H-28/H-29: recover deleted FAT, exFAT and NTFS directory entries and MFT records. Requires filesystem detection and at least one selected volume |
| `--output <OUTPUT>` | `required` | Output directory for carved files (must be empty unless --force) |
| `--force` | `off` | Allow writing into a non-empty output directory |
| `--manifest` | `off` | Write SHA256SUMS for the carved files |
| `--json-report <JSON_REPORT>` | `off` | Write a machine-readable JSON report (schema 1 or 2) |
| `--csv-report <CSV_REPORT>` | `off` | Write a CSV report |
| `--html-report <HTML_REPORT>` | `off` | Write a self-contained HTML report with previews, grouped by camera and date |
| `--report-schema <REPORT_SCHEMA>` | `2` | JSON report schema: 2 (current) or 1 (legacy shape) |
| `--max-output <MAX_OUTPUT>` | `4G` | Cap on bytes written by one scan (0 = unlimited) |
| `--sync <SYNC>` | `batch` | Output durability: each (flush every file), batch, or none |
| `--max-regions <MAX_REGIONS>` | `4096` | Maximum detailed `regions[]` rows before adjacent rows of the same scanned state are summarised (0 = unlimited; H-27) |
| `--case-id <CASE_ID>` | `off` | Case identifier stored in the report |
| `--examiner <EXAMINER>` | `off` | Examiner name stored in the report |
| `--color <COLOR>` | `auto` | When to use colour: auto, always or never (`NO_COLOR` is honoured) |
| `--no-color` | `off` | Never use colour (same as --color never) |
| `--quiet` | `off` | Print only findings, warnings and errors |
| `--verbose` | `off` | More detail: -v lists rejected candidates, -vv adds offsets and signature matches |
| `--debug` | `off` | Show full error chains and backtraces (implies -vv) |
| `--no-banner` | `off` | Do not print the logo, tagline and disclaimer |
| `--json` | `off` | Print one JSON object per finding on stdout (NDJSON); the display stays on stderr |
| `--log-file <PATH>` | `off` | Append a plain-text copy of the run (no colour) to this file |
| `--threads <THREADS>` | `0` | Worker threads (0 = number of CPUs) |
| `--chunk-size <CHUNK_SIZE>` | `4M` | Read chunk size for parallel scanning |
| `--time-budget <TIME_BUDGET>` | `0` | Overall scan wall-clock budget in seconds (0 = unlimited); stops with a partial report |
| `--max-memory <MAX_MEMORY>` | `1G` | Maximum concurrent working memory for carve, join and write buffers; carved output is streamed from the source, not retained in RAM. The E01 chunk table (checked against this value when the image opens) and per-thread inflate buffers are not part of that pool: it is not a total-RSS cap |
| `--max-candidates <MAX_CANDIDATES>` | `1000000` | Deterministic limit on header candidates evaluated (0 = default limit) |
| `--max-work-per-candidate <MAX_WORK_PER_CANDIDATE>` | `268435456` | Deterministic analyzer + validator byte budget for one candidate (0 = unlimited) |
| `--max-validator-memory <MAX_VALIDATOR_MEMORY>` | `268435456` | Maximum working memory for one decode validator (0 = default) (alias: `--max-decode-bytes`) |
| `--max-container-sections <MAX_CONTAINER_SECTIONS>` | `1048576` | Maximum sections in one container segment (0 = unlimited) |
<!-- END GENERATED SCAN FLAG TABLE -->
