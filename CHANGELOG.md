# Changelog

All notable changes to Lazare (formerly CarveX) are documented here. The format is based on
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and this project
adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Changed

- `sha2` and `md-5` move to 0.11 together; the minimum supported Rust
  version rises from 1.85 to 1.88, which `sha2` 0.11.1 and later require
  (D-149).
- The pinned build toolchain moves from Rust 1.100.0 to 1.100.1 (D-149).
- GitHub Actions, `windows-sys` 0.101 and patch releases of `anyhow`,
  `clap`, `serde` and others updated by Dependabot.

## [0.1.0] — 2026-12-16

First public version, *Lazare, veni foras*. The project was renumbered to
0.1.0 on 2026-12-15; the development builds numbered 0.1.0 to 0.3.2 before that
date are recorded in the git history and in
[`docs/VALIDATION.md`](docs/VALIDATION.md). The tool was developed as CarveX and
renamed Lazare on the same day: the binary, crate and Debian package are
`lazare`, the release files `lazare-<platform>`, the environment variables
`LAZARE_*` and the session format `lazare-session`. A first 0.1.0 release
published under the name CarveX was withdrawn and replaced by this one.
The Lazare 0.1.0 release of 2026-12-15 was withdrawn on 2026-12-16, when
the git history was rewritten to drop the old prebuilt binaries (D-148), and
replaced by this build; its changes since then are listed at the end.

### Added

- **Carving with validation** of JPEG, PNG, PDF, DOCX, XLSX and SQLite 3. Each
  candidate is parsed (JPEG markers and scans, PNG chunks and CRC-32, PDF xref
  and trailer, the ZIP directory and OOXML main part, the SQLite header and
  page count) and labelled `verified`, `structural`, `suspect`, `partial` or
  `repaired`. `--validate decode` adds full decoding.
- **Filesystem awareness** for FAT12/16/32, exFAT and NTFS inside MBR, GPT or
  superfloppy layouts: `--mode unallocated` (default) scans only free clusters,
  with `allocated` and `raw` modes, partition selection, backup boot sectors
  and `--free-stream` for one volume's free space.
- **Inputs:** raw/dd, split raw, EnCase E01 segment sets, VHD (fixed and
  dynamic), VMDK (flat and sparse), stdin and raw disk or volume devices on
  Linux and Windows, all opened read-only.
- **`carvex image`** copies a disk or image to raw or E01 with SHA-256 (and MD5
  for E01) and a map of unreadable ranges.
- **Reports:** JSON report (schema 2, with `--report-schema 1` for the older
  shape) and its JSON Schema, CSV, a self-contained HTML review page,
  `--manifest` SHA256SUMS, coded warnings and a coverage map.
- **Opt-in depth:** `--repair` for truncated files, `--fragment-recovery` and
  `--max-fragments` for split files, `--metadata` for deleted directory entries,
  `--save-session` / `--resume` for header discovery.
- **Operations:** parallel extent scanning, memory, output and time budgets,
  cooperative Ctrl-C with a partial report, exit codes 0/1/2/3/4/130, and a
  terminal UI that keeps stdout for machine output.
- **Release tooling:** release archives for Linux (glibc, musl, ARM64), macOS
  and Windows, a Debian package, `install.sh`, SHA-256 checksums and build
  provenance attestations.
- **Documentation:** README with banner and terminal recording; user guide,
  reports reference, how it works, benchmark, limitations and FAQ under
  `docs/`. `bench/render_docs.py` (gate G9) checks the generated option table
  in `docs/USAGE.md` and the test count in `CONTRIBUTING.md`, and
  `scripts/readme_assets.py` regenerates the images.

### Changes since the first Lazare 0.1.0 build (2026-12-15)

#### Added

- **PPTX, MP4, ZIP and RAR carving (D-142).** PowerPoint packages (`.pptx`,
  slide shows and templates) are carved like DOCX and XLSX. Plain ZIP
  archives that are not Office packages (including JAR and EPUB) are carved
  as `zip`; stored and deflated entries are checked with their CRC-32 and the
  archive is `verified`, entries packed with other methods or encrypted keep
  it `structural`. MP4, MOV, M4V and 3GP files are carved by walking their
  top-level boxes from the `ftyp` box; every sample in the `moov` tables must
  fall inside an `mdat` box and H.264/H.265 samples must split into whole NAL
  units. Frames are not decoded, so an MP4 is never better than
  `structural`. HEIC, AVIF and other still-image `ftyp` brands are skipped.
  RAR 1.5–4.x and RAR 5 archives are carved by walking their block chains
  with the header CRCs; stored, unencrypted files are checked with their
  CRC-32 and a fully checked archive is `verified`. Archives with encrypted
  headers are skipped. New fuzz target `archives_media`.
- **RPM package (D-146).** Releases now also publish
  `lazare-<version>-1.x86_64.rpm` for Fedora, RHEL and their rebuilds. It
  carries the same static musl binary as the `.deb`, declares no
  requirements, is listed in `SHA256SUMS` and attested; the release workflow
  installs and runs it in Fedora and Rocky Linux 9 containers before
  publishing.
- **SBOM release asset (D-147).** Releases attach
  `lazare-<version>.spdx.json`, the SPDX bill of materials of the build,
  listed in `SHA256SUMS` and attested with the binaries.
- **Release checks (D-147).** A tag is published only when the `ci`
  workflow passed on that commit, and the x86_64 macOS binary is run under
  Rosetta 2 before it is packaged.

#### Changed

- **The default `--types` now also covers `pptx`, `mp4`, `zip` and `rar`**
  (D-141 made every supported type the default). `--types` narrows the set
  as before; `--types zip` never carves an Office package.
- A JPEG or PNG inside a complete ZIP, PPTX, RAR or MP4 is now suppressed as
  nested by default, as it already was inside DOCX and XLSX; `--keep-nested`
  keeps it.
- `--repair` rebuilds the directory of a cut PPTX or ZIP like DOCX and XLSX.
  MP4 and RAR repair is not supported: their candidates stay `partial`.
- **Library:** `ScanOptions::default()` now leaves B-06 fragment recovery off,
  matching `lazare scan` without `--fragment-recovery` (D-143, LZ-09).
- Sizes such as `--max-memory` are parsed exactly; a value above
  18446744073709551615 bytes is an error instead of meaning "no limit"
  (D-143, LZ-10).
- CSV report cells that start with `=`, `+`, `-`, `@`, a tab or a carriage
  return get a leading `'` so spreadsheets do not run them as formulas
  (D-143, LZ-06).
- The panic and write-failure injection hooks (`LAZARE_TEST_PANIC_AT_OFFSET`,
  `LAZARE_TEST_WRITE_FAIL_*`) are no longer in release builds; they need the
  `test-hooks` feature (D-143, LZ-11).
- The JSON, CSV and HTML reports follow `--sync`: they are flushed before
  their rename and the report directory after it, unless `--sync none`
  (D-144, LZ-15). **Library:** new `write_json_with_sync` and
  `write_csv_with_sync`.
- Under a tight `--max-memory`, B-06 gap flags for nearby fragment heads are
  computed once and shared instead of re-read for every head (D-144, LZ-16).
- **Internal:** `src/scan.rs` was split into one submodule per scan stage
  (`src/scan/`). Nothing a user or a library caller sees changed: options,
  output, reports, exit codes and the `lazare::scan::` paths are the same
  (D-145, LZ-13).
- **Library:** `image::fuzz_support`, `scan::fuzz_fragment_join` and
  `scan::fuzz_png_crc_oracle` are only built with the new `fuzzing` feature
  (or in tests), so release binaries no longer contain them (D-147).
- The crates.io package holds only the sources (76 files instead of 549
  files and 28.9 MB), and `lazare-winio` is publishable (D-147).
- **Internal:** CI jobs have time limits and cancel superseded runs, actions
  are pinned by commit, the toolchain is read from `rust-toolchain.toml`
  only, fuzzing runs in its own workflow with a cached corpus, and
  Dependabot proposes weekly updates (D-147).

#### Fixed

- A VHD block allocation table, a VMDK embedded descriptor and VMDK grain
  directories are charged to `--max-memory` before they are read; crafted
  headers could make `info` or `scan` abort on a gigabyte allocation
  (D-143, LZ-01, LZ-02, LZ-03).
- B-06 gap flags are reserved against the memory budget before they are
  allocated, and cache hits no longer copy them (D-143, LZ-04).
- A VMDK grain table loaded by two threads at once is counted once in the
  table cache (D-143, LZ-08).
- Metadata-only results and the CSV report are written through a private
  temporary file and a rename, so a symlink at the target is not followed;
  reports are no longer deleted before the rename that replaces them
  (D-143, LZ-05, LZ-06, LZ-07).
- CI installs the pinned 1.100.0 toolchain, and stale "0.2.0" strings and the
  report schema `$id` were corrected (D-143, LZ-12).
- CSV report cells whose first non-blank character is `=`, `+`, `-` or `@`
  are neutralised too (D-144, LZ-17).

#### Removed

- **Archived review harnesses and orphaned records (D-147).** `docs/guide.md`,
  the `docs/*harness*.md` files, gate logs and baselines that nothing cites,
  and six one-off scripts were removed; files in the evidence manifest stay.
- **The committed `dist/` binaries (D-146).** The repository no longer keeps
  prebuilt Linux and Windows binaries; the release assets are the only
  binaries the project publishes. `scripts/check_dist.sh`, its gate step and
  the CI steps that ran the committed binaries were removed, so a source
  change no longer needs a binary rebuild commit. `dist/` is now a
  git-ignored output directory of the release workflow. The old binaries
  were later removed from the git history as well (D-148).

[Unreleased]: https://github.com/logosnexus/lazare/compare/v0.1.0...HEAD
[0.1.0]: https://github.com/logosnexus/lazare/releases/tag/v0.1.0
