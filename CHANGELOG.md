# Changelog

All notable changes to Lazare (formerly CarveX) are documented here. The format is based on
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and this project
adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.1.0] — 2026-12-15

First public version, *Lazare, veni foras*. The project was renumbered to
0.1.0 on 2026-12-15; the development builds numbered 0.1.0 to 0.3.2 before that
date are recorded in the git history and in
[`docs/VALIDATION.md`](docs/VALIDATION.md). The tool was developed as CarveX and
renamed Lazare on the same day: the binary, crate and Debian package are
`lazare`, the release files `lazare-<platform>`, the environment variables
`LAZARE_*` and the session format `lazare-session`. A first 0.1.0 release
published under the name CarveX was withdrawn and replaced by this one.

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
