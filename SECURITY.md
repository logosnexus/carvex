# Security policy

## Support

| Version | Status |
|---|---|
| 0.1.x | Supported (current release) |

## Reporting vulnerabilities

Report a vulnerability privately through GitHub: open the repository's
**Security** tab and choose **Report a vulnerability** (private vulnerability
reporting). Do **not** open a public issue for an unpatched vulnerability.

When reporting, please include: version/commit, platform, reproduction steps
(minimal sample image or fixture-generating script), expected impact, and
whether you have already disclosed it publicly.

## Scope

**In scope:**

- File reads/writes on the runner's machine via the CLI (output paths, `--json-report`, …).
- Processing **untrusted** data from disk images: the JPEG, PNG, PDF, DOCX,
  XLSX, PPTX, SQLite, MP4, ZIP and RAR parsers, the FAT32, exFAT and NTFS
  readers, partition tables, and the E01, VHD, VMDK and split-image
  containers — i.e., any user-supplied image.
- Memory allocations whose size/source is influenced by image data (capped allocation).

**Out of scope:**

- Vulnerabilities in dependencies themselves; report those upstream. CI runs
  `cargo deny` (advisories, licenses, sources) on every push, and Dependabot
  proposes updates weekly.
- Lazare does not open files from the network and does not run code from images;
  "open image ⇒ code execution" attacks are outside this model.

## Security-related design commitments

- **No `unsafe`** in the Lazare crate (`#![forbid(unsafe_code)]` at the crate
  root). The Windows device-geometry queries need `DeviceIoControl` and live in
  the separate `lazare-winio` crate, the only place `unsafe` is allowed.
- **The source image is opened read-only.** Carved files are written only below
  the output directory, and a directory on the way that is a symbolic link is
  refused. Report, log, session and map files are written to the paths given
  for them; every output is refused when it is the source or, by default, on
  the source device.
- **No panics on image data:** the `src/fs/*` and `src/signatures/*` modules
  deny `unwrap_used`/`expect_used`/`indexing_slicing`; corrupt-data errors
  return `Err` or are filtered out rather than crashing the process.
- **Image-derived memory limits:** every allocation derived from image data is
  bounded by `--max-memory` / `--max-size` / `--max-truncated-size`, except
  the FAT tables kept from volume detection for the metadata pass, which have
  a cap of their own of 1 GiB across all volumes.
- Fuzzing: every parser has a cargo-fuzz target (25 targets). CI fuzzes each
  for 60 s on every push and pull request and for 10 minutes nightly, keeping
  the corpus it grows (`.github/workflows/fuzz.yml`). This is not exhaustive
  fuzzing; earlier executed evidence is recorded in `docs/VALIDATION.md §4`.

## Reporting non-vulnerability issues

Panics/ICEs on truncated images, incorrect figures, incorrect exit codes: open
a regular issue with the sample image and the output of `scripts/review_repro.py`.
