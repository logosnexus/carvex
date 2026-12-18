# User guide

This guide describes every `lazare` command, the input formats it reads, how a
scan chooses what to read, and what each exit code means. If you have not used
Lazare before, start with the [quick start](QUICKSTART.md); for installation
see the [installation guide](INSTALL.md).

Run `lazare --help` or `lazare <command> --help` for the authoritative text of
the version you have installed.

## Contents

- [Commands at a glance](#commands-at-a-glance)
- [Input images and devices](#input-images-and-devices)
- [`lazare info`: inspect an image](#lazare-info-inspect-an-image)
- [`lazare scan`: recover files](#lazare-scan-recover-files)
  - [Scan modes](#scan-modes)
  - [Partitions and gaps](#partitions-and-gaps)
  - [File types](#file-types)
  - [Validation, filtering and repair](#validation-filtering-and-repair)
  - [Reports and outputs](#reports-and-outputs)
  - [Resource limits](#resource-limits)
  - [Opt-in analysis](#opt-in-analysis)
- [`lazare image`: copy a source to raw or E01](#lazare-image-copy-a-source-to-raw-or-e01)
- [`lazare signatures`: list signatures](#lazare-signatures-list-signatures)
- [Terminal output and scripting](#terminal-output-and-scripting)
- [Exit codes](#exit-codes)
- [Recipes](#recipes)
- [Reference: all `lazare scan` options](#reference-all-lazare-scan-options)

## Commands at a glance

| Command | What it does | Writes |
|---|---|---|
| `lazare info IMAGE` | Detects partitions and filesystems and prints volume geometry, free clusters and the region map. | Nothing |
| `lazare scan IMAGE -o DIR` | Carves files from the image and writes them with optional reports. | `DIR`, report files |
| `lazare image SOURCE -o FILE` | Copies a disk, device or image to one raw file or one E01 segment, with a map of unreadable ranges. | `FILE`, the map |
| `lazare signatures` | Lists the built-in signatures and their validators. | Nothing |

No command ever opens the source for writing. The display options
`--color`, `--no-color` and `--debug` are accepted by every command;
`--no-banner` by `info`, `scan` and `image`.

## Input images and devices

`IMAGE` (and the `SOURCE` of `lazare image`) can be any of the following. The
container is detected from magic bytes and segment names; pass
`--input-format` to force one.

| Input | `--input-format` | Notes |
|---|---|---|
| Raw or dd image | `raw` | A single file, read directly. |
| Split raw image | `split` | Concatenated segments `disk.001`, `disk.002`, … Open any segment. |
| EnCase E01 set | `e01` | Segments `.E01` … `.E99`, then `.EAA` … `.ZZZ` (up to 14 971 files). Open any segment; at most 64 segment files are open at once. |
| VHD | `vhd` | Fixed or dynamic. The dynamic reader uses the block allocation table; `--vhd-sector-bitmap honour` also applies the per-sector bitmap. |
| VMDK | `vmdk` | A descriptor with flat or sparse extents. Extents outside the descriptor's directory are refused unless you pass `--allow-external-extents`. |
| Standard input | `stdin` (or `-`) | Spooled to a temporary file (random access is required) and removed when the command exits. Limit with `--max-stdin-bytes`, place with `--spool-dir`. |
| Physical device | `raw` | `/dev/sdb` on Linux; `\\.\PhysicalDrive2` or `\\.\E:` on Windows from an elevated shell. On Windows the length and sector size come from the device and reads are sector-aligned. |

Before reading an E01 set, Lazare checks that it is whole and from one
acquisition: segment numbers must match the file names and start at 1, the
last segment must end the set, and the set identifiers must agree. A missing
or foreign segment is reported by name.

Recognised but unsupported variants are refused with an explicit error rather
than read partially: EWF2/Ex01, Lx01, LVF/L01, encrypted E01, differencing VHD,
ESX/COWD and compressed streamOptimized VMDK. Convert those with another
forensic tool first.

When a byte range cannot be read, `--on-read-error zero-fill` (the default)
substitutes zeroes and records the range in `unreadable_regions[]`;
`--on-read-error abort` stops instead.

## `lazare info`: inspect an image

```text
lazare info IMAGE [--input-format FMT] [--partition N | --offset BYTES] [--json]
```

`info` prints the filesystem type, partition offset, volume label, cluster
geometry, free clusters and free extents, followed by every detected volume
and the region map that a default scan would read. `--partition N` shows one
partition, `--offset BYTES` forces the boot-sector offset, and `--json` prints
the same data as JSON on stdout (`volumes[]`, `regions[]`, `filesystem`).

```console
$ lazare info disk.img
Image          : disk.img
Filesystem     : FAT32 (8.00 MiB)
Partition      : none (superfloppy/volume image)
Volume label   : LAZARESMOKE
Geometry       : 512 B/sector x 8 sectors/cluster = 4096 B/cluster
Clusters       : 2028
Free clusters  : 2013 (99.3%, 7.86 MiB)
Free extents   : 2 (largest 7.80 MiB)
...
Volumes detected : 1 (default scan selects all volumes and gaps)
  [1] FAT32 at byte 0 (8.00 MiB), default scan: yes
Regions:
  allocated   offset=0            len=86016 (84.0 KiB) scanned=no
  free        offset=86016        len=65536 (64.0 KiB) scanned=yes
  allocated   offset=151552       len=57344 (56.0 KiB) scanned=no
  free        offset=208896       len=8179712 (7.80 MiB) scanned=yes
```

If `info` reports an unsupported filesystem, a scan can still run in `raw`
mode. An unsupported filesystem does not mean there are no deleted files; it
means Lazare cannot use allocation metadata to limit the scan.

## `lazare scan`: recover files

```text
lazare scan IMAGE -o OUT [OPTIONS]
```

`OUT` must be empty or absent unless you pass `--force`. Each carved file is
streamed from the source, verified by SHA-256 and only then renamed into
place, so an interrupted run never leaves a half-written file under its final
name.

### Scan modes

`--mode` selects which bytes are searched.

| Mode | Reads | Use it for |
|---|---|---|
| `auto` (default) | `unallocated` when a supported filesystem is found, otherwise `raw` | Everyday recovery |
| `unallocated` | Free clusters of every selected FAT12/16/32, exFAT or NTFS volume | Deleted files only; fails if no filesystem is found |
| `raw` | The whole image | Unknown or damaged filesystems, comparison runs |
| `allocated` | The complement of the free extents | Auditing files that still exist |

`--no-fs` skips filesystem detection entirely, so the whole image is scanned
raw; it cannot be combined with `--mode unallocated` or `--mode allocated`.
`--offset BYTES` forces the boot-sector offset of a volume that detection
misses.

### Partitions and gaps

By default Lazare reads MBR and GPT partition tables (or a superfloppy volume
with no table), scans the free space of **every** supported volume, and
raw-scans every gap and unsupported partition, so no region of the image is
skipped.

| Option | Effect |
|---|---|
| `--partition all` | Every supported volume (default). |
| `--partition largest` | The largest supported volume only. |
| `--partition N` | Partition `N` (1-based) only. |
| `--no-gaps` | Do not scan gaps and unsupported partitions. |
| `--include-gaps` | Scan them (default; kept for older scripts). |

Anything you choose not to scan is still reported: `volumes[]` and `regions[]`
in the JSON report list every volume and region with a `scanned` flag, a
coded warning names each one, and the run exits with code 3. To reproduce the
earlier single-volume behaviour (largest volume only, no gaps) use
`--partition largest --no-gaps`.

When the boot sector of a volume is wiped, the backup copy that the format
keeps is used instead (FAT32 sector 6, exFAT sector 12, NTFS the last sector)
and the report says so with `FS_BOOT_BACKUP_USED`. A partition that is
recognised but cannot be parsed raises `VOLUME_PARSE_FAILED` and is scanned
raw; its regions carry `may_contain_allocated: true`.

### File types

Without `--types`, every signature is searched: JPEG, PNG, PDF, DOCX, XLSX,
PPTX, SQLite, MP4, ZIP and RAR. `--types` takes a comma-separated subset (`jpg`
is accepted for `jpeg`, `m4v` for `mp4`). A ZIP that is a DOCX, XLSX or PPTX
package is carved only under that type, so `--types zip` alone skips Office
files:

```bash
lazare scan disk.img -o photos --types jpeg,png
```

`--min-size` (default 256 bytes) drops tiny carves and `--max-size` (default
64 MiB) bounds how far past a header Lazare looks for the end of a file. Raise
`--max-size` when looking for videos or large archives; a longer file is
reported truncated at the limit. A truncated file longer than
`--max-truncated-size` (default 16 MiB) is not written, so raise both for large
files. `--metadata` reads a deleted file up to the same `--max-size`, within
`--max-memory` and `--max-output`; a deleted file longer than that is kept as
a partial row of its first bytes, whatever `--max-truncated-size` says.

### Validation, filtering and repair

| Option | Effect |
|---|---|
| `--validate structure` | Default. Walks the file structure (markers, chunks, xref, ZIP directory, SQLite header, MP4 boxes, RAR blocks). |
| `--validate decode` | Also checks the payload where supported: PNG inflation and CRCs, the PDF object graph and page tree, ZIP entry CRC-32 and sizes, the SQLite page graph, MP4 sample tables and NAL lengths, the CRC-32 of stored RAR files. PDF page content is not rendered and MP4 frames are not decoded. |
| `--min-score N` | Minimum structural score from 0 to 100 (default 50). |
| `--complete-only` | Write only files whose footer was found. |
| `--verified-only` | Write only files whose `validity` is `verified`. |
| `--dedupe-hashes` | Drop later files with an identical SHA-256. |
| `--keep-nested` | Keep images and PDFs embedded inside a complete carved file (removed by default to avoid duplicates). |
| `--pdf-eof smart\|first\|last` | How to choose among several `%%EOF` markers in a PDF. |
| `--align none\|auto\|cluster\|sector` | Accept only headers at the given alignment. |
| `--repair` | Rebuild a truncated PDF, PNG, JPEG, DOCX, XLSX, PPTX or ZIP, and keep the result only if the deep validator passes. SQLite, MP4 and RAR are not repaired. |
| `--max-truncated-size` | Largest truncated file written without `--repair` (default 16 MiB). |

The difference between `status=complete` and `validity=verified`, and what a
repaired file records, is explained in [Reports and evidence](REPORTS.md).

### Reports and outputs

| Option | Writes |
|---|---|
| `--manifest` | `OUT/SHA256SUMS` with the hash and validity of each carved file. |
| `--json-report FILE` | The schema-2 JSON report ([schema](report.schema.json)). `--report-schema 1` writes the older schema-1 shape. |
| `--csv-report FILE` | One row per carved file. |
| `--html-report FILE` | A self-contained review page with previews, grouped by camera and day. |
| `--case-id`, `--examiner` | Case details stored in the report. |
| `--hash-image` | A SHA-256 of the whole source, streamed (can be slow). |
| `--max-output` | Cap on bytes written by one scan (default 4 GiB). |
| `--sync each\|batch\|none` | How often outputs are flushed to disk (default `batch`). |

### Resource limits

Every limit is enforced deterministically where possible; hitting one writes
a partial report, emits a coded warning and exits 3.

| Option | Default | Bounds |
|---|---|---|
| `--threads` | number of CPUs | Worker threads. |
| `--chunk-size` | 4 MiB | Read size per parallel task. |
| `--max-memory` | 1 GiB | Concurrent carve, join and write buffers (not total process memory). Also checked against the E01 chunk table when the image opens. |
| `--max-candidates` | 1 000 000 | Header candidates evaluated. |
| `--max-work-per-candidate` | 256 MiB | Analyzer and validator bytes for one candidate. |
| `--max-validator-memory` | 256 MiB | Working memory of one decode validator. |
| `--time-budget` | unlimited | Wall-clock seconds for the whole scan; marks the report `nondeterministic_stop: true`. |

### Opt-in analysis

These options do extra work or write extra files, so none of them is on by
default.

- **`--metadata`** recovers deleted directory entries: names, sizes and times
  from FAT12/16/32, exFAT and NTFS (`$MFT`, including `$ATTRIBUTE_LIST`). It
  annotates carved files and can add files the carver missed. Recovered names
  are reported, never used as output paths. NTFS run lists give the exact
  fragments, so this is the way to recover a large file that is split into
  several pieces: a carve ends at the end of its free extent and the report
  says `PARTIAL_AT_EXTENT_END`. A file above `--max-size` keeps its first
  bytes as a `partial` row and a warning names it (exit 3). A row that extends
  a carved prefix is cross-referenced with `extends_seq_N` and
  `extended_by_seq_M` in `metadata_notes`.
- **`--metadata-history logfile,usn,vss`** (or `all`; needs `--metadata`)
  looks further on NTFS for deleted files whose `$MFT` record a new file has
  taken (D-153). `logfile` rebuilds old record images from `$LogFile`, `vss`
  reads the `$MFT` of each Volume Shadow Copy snapshot (and the file's bytes as
  they were then), and `usn` names the deletions `$UsnJrnl` records, so a
  name can be put on a rebuilt record and a deletion that nothing could
  recover is counted. These rows have `metadata_notes` such as
  `logfile_dealloc_image`, `logfile_replayed_image`, `vss_snapshot_copy` and
  `mft_record_reused`; they are at most `structural`, never `verified`, and a
  `METADATA_HISTORY` warning counts what each source read and added.
- **`--index-reassembly`** (experimental, D-156) follows the index of an MP4
  (its sample table), a ZIP, DOCX, XLSX or PPTX (its central directory) or a
  SQLite database (its b-tree pages) through the free space of a detected
  volume, so a file split into any number of pieces, in any order and with
  other data between them, can be put back together. Every piece is placed by
  a check of the format's own (a sample's NAL units, an entry's CRC-32, a
  b-tree page in its key range), and the result must pass the same deep
  validation as a carve: `verified` for the ZIP family and SQLite,
  `structural` for MP4. A result that more than one placement explains is
  `suspect`. Its row has a `join` block whose `method` is
  `index_mp4_sample_table`, `index_zip_central_directory` or
  `index_sqlite_btree`. The `INDEX_REASSEMBLY` warning counts what the stage
  did. It runs after `--fragment-recovery` when both are given and leaves a
  head that B-06 joined alone.
- **`--fragment-recovery`** joins a file split into two fragments when the gap
  between them is filler (zeroes, a few distinct bytes or a short repeating
  pattern) or starts with another file's header. It works for every type; a
  join is written only if the validator proves the result, as `verified` for
  JPEG, PNG, PDF, ZIP, DOCX, XLSX, PPTX, RAR and SQLite, and as `structural`
  for MP4, which nothing decodes (`--verified-only` withholds those). Its row
  has `source: bgc` and, for PNG, SQLite and MP4, a `join` block that says what
  proved it. `--max-gap`, `--max-frag-candidates` and `--frag-time-limit` bound
  it. With `--validate decode`, PNG pieces are also joined by chunk CRC-32, and
  `--max-fragments N` (up to 8) chains more than two PNG pieces.
- **`--image-reassembly`** (experimental, D-155, needs `--fragment-recovery`)
  reassembles JPEG and PNG files split into any number of fragments with other
  data between them, by how well the picture continues across each cluster
  boundary. JPEG results are always `suspect`; PNG results are kept only when
  every chunk CRC matches. `--max-gap` and the B-06 budgets bound it.
- **`--free-stream`** adds a pass over one volume's free space read as a single
  stream of concatenated free extents, to catch files fragmented in ascending
  order. It needs exactly one selected volume and never reads allocated
  clusters.
- **`--save-session FILE` / `--resume FILE`** store the result of header
  discovery, the stage that reads the whole image, so a later scan of the same
  image with other second-stage options (`--min-score`, `--validate decode`,
  `--repair`, `--min-size`, a subset of `--types`) skips it. A session is
  accepted only for the same tool version, image fingerprint and discovery
  settings.

How each of these works, and the evidence behind it, is in
[How it works](HOW_IT_WORKS.md).

## `lazare image`: copy a source to raw or E01

```text
lazare image SOURCE -o FILE [--map FILE] [--retries N] [--sparse] [--force]
lazare image SOURCE -o FILE.E01 [--compression none|fast|best]
             [--case-number T] [--evidence-number T] [--description T]
             [--examiner T] [--notes T]
```

`lazare image` makes a single-pass copy of anything `scan` can open (a raw,
split, E01, VHD or VMDK image, stdin, or a device) to one raw file or one
EWF-E01 segment.

- A range that cannot be read is written as zeroes and listed, with its
  reason, in the JSON map (`--map`). `--retries` (default 2) gives each failing
  sector more attempts; `--on-read-error abort` stops at the first sector that
  still fails. `--sparse` leaves holes for zero blocks in a raw output.
- An output named `*.E01`, or `--output-format e01`, writes 32 KiB zlib chunks
  (`--compression`), an MD5 `hash` section, an `error2` section for unreadable
  sectors and the case fields in `header2` and `header`. The summary and map
  add the MD5. `--output-format raw` keeps a raw copy under any name.
- The copy is written to a temporary file and published only when complete.
  Nothing is overwritten without `--force`, and the source can never be the
  destination.

`lazare image` writes one E01 segment file (so a FAT32 destination limits the
image to 4 GiB) and does not write the SHA-1 `digest` section, EWF2 (`.Ex01`)
or passwords. Its E01 files are checked against the libyal EWF specification
and read back by Lazare's own reader; they have not yet been opened in EnCase,
FTK Imager or libewf. It is a single pass with sector retries, not a
data-recovery imager: for a failing disk, use a dedicated tool such as GNU
ddrescue first.

Exit status: `0` complete, `3` complete with unreadable ranges, `4`
interrupted (`130` after a second Ctrl-C), `1` error.

## `lazare signatures`: list signatures

```console
$ lazare signatures
Lazare built-in signatures and structural validators

TYPE   EXT   HEADER                       FOOTER                 VALIDATION
------ ----- ---------------------------- ---------------------- ------------------------------
JPEG   .jpg  FF D8 FF                     FF D9                  marker/segment walk, SOF, SOS, EOI
PNG    .png  89 50 4E 47 0D 0A 1A 0A      49 45 4E 44 AE 42 60 82 chunk walk, IHDR/IDAT/IEND, CRC-32
PDF    .pdf  25 50 44 46 2D               %%EOF                  xref/startxref, trailer /Root, revisions
DOCX   .docx 50 4B 03 04                  50 4B 05 06 (EOCD)     ZIP entries/central dir, OOXML main part
XLSX   .xlsx 50 4B 03 04                  50 4B 05 06 (EOCD)     ZIP entries/central dir, OOXML main part
SQLite .sqlite 53 51 4C 69 74 65 20 66 6F 72 6D 61 74 20 33 00 none (header page count) header, page count; decode: page walk
PPTX   .pptx 50 4B 03 04                  50 4B 05 06 (EOCD)     ZIP entries/central dir, OOXML main part
MP4    .mp4  @4 66 74 79 70               none (box sizes)       box walk, moov/mdat; decode: sample table, NAL lengths
ZIP    .zip  50 4B 03 04                  50 4B 05 06 (EOCD)     ZIP entries/central dir; decode: CRC-32
RAR    .rar  52 61 72 21 1A 07            end-of-archive block   block walk, header CRCs; decode: stored-file CRC
```

## Terminal output and scripting

Everything meant for people goes to **stderr**: the banner, the run
configuration, timestamped log lines (UTC), one live status line, a `[+]` line
per carved file, a results table by type and a summary. **stdout** is reserved
for machine output: `info`, `signatures`, and with `scan --json` one JSON
object per finding (NDJSON).

```bash
lazare scan disk.img -o recovered --json -q > findings.ndjson
```

In a pipe or a file there is no banner, colour or status line. `--color
auto|always|never`, `--no-color` (and the `NO_COLOR` variable), `--no-banner`,
`-q`, `-v`/`-vv`, `--debug` and `--log-file PATH` change only what is shown,
never what is carved, the reports or the exit status. The banner is drawn with
block characters on terminals known to render them and as ASCII elsewhere.
The full layout is in [Terminal output](UI.md).

## Exit codes

Exit codes are part of the CLI contract and are stable across releases.

| Code | Meaning | Report |
|---|---|---|
| `0` | Success: every planned region was scanned and no limit was hit. | Complete |
| `1` | Runtime error (I/O, no filesystem in `unallocated` mode, invalid image). | Partial, with `READ_ABORTED`, when the error happens mid-scan |
| `2` | Invalid command line. | None |
| `3` | **Finished but incomplete**: a region was skipped or a limit was reached. `warnings[]` says which. | Complete for what was scanned |
| `4` | Interrupted by the first Ctrl-C (SIGINT): the run stops cooperatively and keeps the files already written. | Partial, `interrupted: true` |
| `130` | A second Ctrl-C: the current output batch finishes, temporary files are removed and the partial report is written. A third Ctrl-C exits at once without a report and may leave `*.tmp*` files. | Partial |

A stop that arrives while a very large E01 is still opening has scanned
nothing, so no report is written; the exit code is that of the stop.

## Recipes

Recover only documents and databases from partition 2:

```bash
lazare scan disk.img -o docs --partition 2 --types pdf,docx,xlsx,sqlite
```

Compare unallocated and whole-image results:

```bash
lazare scan disk.img -o out-unalloc --json-report unalloc.json
lazare scan disk.img -o out-raw --mode raw --no-fs --json-report raw.json
```

Scan an E01 set read from another directory, with a case record:

```bash
lazare scan /cases/2026-041/disk.E01 -o /work/recovered \
  --case-id 2026-041 --examiner "J. Doe" \
  --manifest --json-report /work/report.json
```

Deep-validate, repair and keep only proven files:

```bash
lazare scan disk.img -o proven --validate decode --repair --verified-only
```

Run discovery once, then try stricter settings without re-reading the image:

```bash
lazare scan big.img -o pass1 --save-session big.session
lazare scan big.img -o pass2 --resume big.session --validate decode --min-score 80
```

Scan an image streamed from another machine:

```bash
ssh evidence-host 'cat /images/disk.img' | lazare scan - -o recovered --spool-dir /work
```

Convert an E01 set to a raw image, keeping holes for zero blocks:

```bash
lazare image evidence.E01 -o evidence.raw --sparse --map evidence.map.json
```

## Reference: all `lazare scan` options

This table is generated from `lazare scan --help` by `bench/render_docs.py`
and checked by the release gate; do not edit it by hand. After changing the
CLI, run `python3 bench/render_docs.py --write --lazare target/release/lazare`.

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
| `--types <TYPES>` | `jpeg,png,pdf,docx,xlsx,sqlite,pptx,mp4,zip,rar` | Comma-separated types: jpeg,jpg,png,pdf,docx,xlsx,pptx,sqlite,mp4,zip,rar (default: all) |
| `--validate <VALIDATE>` | `structure` | Validate structure only, or also decode the payload |
| `--min-size <MIN_SIZE>` | `256` | Minimum carved file size (bytes, suffix K/M/G allowed) |
| `--max-size <MAX_SIZE>` | `64M` | Maximum bytes to inspect after a header before giving up |
| `--min-score <MIN_SCORE>` | `50` | Minimum structural validation score (0-100) |
| `--max-truncated-size <MAX_TRUNCATED_SIZE>` | `16M` | Maximum size of a truncated file written without --repair (0 = unlimited) |
| `--pdf-eof <PDF_EOF>` | `smart` | PDF %%EOF selection strategy |
| `--align <ALIGN>` | `none` | Candidate alignment: none (historical), auto, cluster, sector |
| `--repair` | `off` | Repair truncated files only with a deep proof (PDF: xref/trailer rebuild; DOCX/XLSX/PPTX/ZIP: central directory rebuilt from verified entries; PNG/JPEG: crop to recovered rows); progressive JPEG and interlaced PNG stay partial |
| `--repair-rescore` | `off` | With --repair, score a deep-validated repair on the repaired bytes for --min-score; this is the default (§9 Q13 / D-79) |
| `--no-repair-rescore` | `off` | With --repair, keep the carved-prefix score for --min-score (legacy pre-Q13 behavior) |
| `--complete-only` | `off` | Only write files whose footer was found, not verified (see validity) |
| `--verified-only` | `off` | Only write files whose authoritative validity is verified |
| `--dedupe-hashes` | `off` | Drop later files with an identical SHA-256; identical B-06 joins are always collapsed (L5) |
| `--keep-nested` | `off` | Keep images/PDFs embedded inside a complete carved container |
| `--fragment-recovery` | `off` | Opt in to bounded B-06 gap carving (filler/header gaps; PNG chunk-CRC gaps) Filler is zero/low-cardinality (<=8 distinct bytes) or a repeated period <=32. Every type is joined; MP4 joins are structural, the others verified. PNG chunk-CRC gaps require both --fragment-recovery and --validate decode; with --fragment-recovery alone those gaps are not joined. A unique CRC match is still checked by deep decode validation; ambiguous joins are suspect |
| `--max-gap <MAX_GAP>` | `16` | Maximum gap between joined fragments, in clusters (B-06) |
| `--max-frag-candidates <MAX_FRAG_CANDIDATES>` | `1024` | Maximum candidate joins evaluated by B-06 |
| `--frag-time-limit <FRAG_TIME_LIMIT>` | `5000` | Wall-clock budget for B-06, in milliseconds |
| `--max-fragments <MAX_FRAGMENTS>` | `2` | Join a PNG of up to this many fragments, closing each break with the chunk CRC-32 (experimental; needs --fragment-recovery and --validate decode; 2 keeps B-06 as it was) |
| `--image-reassembly` | `off` | Experimental (D-155): reassemble JPEG and PNG files in any number of fragments by how well each cluster continues the image; JPEG results are always suspect, PNG results are kept only when every chunk CRC matches (needs --fragment-recovery) |
| `--free-stream` | `off` | H-27: add a second pass over one volume's free-space stream (concatenated free extents). Only ascending-LBA fragments are recovered; allocated clusters are never read. Requires exactly one selected volume and filesystem detection |
| `--metadata` | `off` | H-28/H-29: recover deleted FAT, exFAT and NTFS directory entries and MFT records. Requires filesystem detection and at least one selected volume |
| `--metadata-history <SOURCES>` | `off` | D-153: with --metadata on NTFS, also look for deleted files whose MFT record was reused: record images in `$LogFile`, the `$MFT` of Volume Shadow Copy snapshots, and deletions named in `$UsnJrnl`. Comma-separated: logfile, usn, vss or all |
| `--index-reassembly` | `off` | D-156 (experimental): reassemble MP4, ZIP/DOCX/XLSX/PPTX and SQLite files split into any number of pieces by following the file's own index (MP4 sample table, ZIP central directory, SQLite b-tree pages) through the volume's free space. Needs filesystem detection. MP4 results are structural; a result more than one placement explains is suspect |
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
