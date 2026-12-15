# Changelog

All notable changes to Lazare are documented here. The format is based on
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and this project
adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Documentation

- Rewrote the README as a short landing page with a banner, a real terminal
  recording and links to new pages: `docs/USAGE.md`, `docs/REPORTS.md`,
  `docs/HOW_IT_WORKS.md`, `docs/BENCHMARK.md`, `docs/LIMITATIONS.md` and
  `docs/FAQ.md`. The generated scan flag table moved to `docs/USAGE.md` and
  the generated test count to `CONTRIBUTING.md`; `bench/render_docs.py`
  (G9) checks them there. `scripts/readme_assets.py` regenerates the images.

## [0.0.5] — 2026-12-14

### Added

- `lazare image` writes E01 (D-138): an output named `*.E01` or
  `--output-format e01` gives one EWF-E01 segment with zlib chunks
  (`--compression none|fast|best`), an MD5 `hash` section, an `error2` section
  for unreadable ranges and the case fields `--case-number`,
  `--evidence-number`, `--description`, `--examiner`, `--notes`. The map gains
  `output_format`, `image_size` and, for E01, `md5`. New dependency: `md-5`
  (RustCrypto, the family of `sha2`).
- DOCX, XLSX and SQLite carving (D-137; in the default set since D-141):
  `--types docx,xlsx,sqlite`. DOCX and XLSX are walked as ZIP archives,
  told apart by the OOXML main part, and checked entry by entry (CRC-32) with
  `--validate decode`; `--repair` rebuilds the central directory of a truncated
  package from its verified entries. SQLite is sized from its header page count
  and, with `--validate decode`, every page must belong to exactly one b-tree,
  overflow chain, freelist or pointer map, record sizes must match and rowids
  must be in order; row values and index agreement are not checked, so run
  `PRAGMA integrity_check` on a recovered database before relying on it. Not supported: encrypted, ZIP64 or
  multi-disk archives, PowerPoint and `.xlsb`, SQLite headers older than 3.7.0,
  SQLite repair, `-wal` files, B-06 fragment recovery for these types. New fuzz
  target `office_sqlite`. The report schema's `type` enum gains `docx`, `xlsx`,
  `sqlite`.
- Five features from the comparison with commercial recovery tools (D-128 to
  D-132). The filesystem support is the default (D-133); the other four stay
  behind their own flag or command. Against the shipped `dist/` binary the
  raw-carving matrix (`ab_bench.py --matrix`, 24 rows) is identical on three
  images and so are 28 of the 32 filesystem-aware rows (report, tree digest,
  exit code) on the four benchmark images; the four that differ are the NTFS
  `--metadata` rows listed under Fixed.
  - Filesystem support (D-128, default since D-133; `info`, `scan`): FAT12,
    FAT16 and exFAT volumes, deleted-entry names for them (exFAT `NoFatChain`
    files byte-exact, a chained file marked as an assumption), the backup boot
    sector when sector 0 is wiped (`FS_BOOT_BACKUP_USED`), and NTFS
    `$ATTRIBUTE_LIST` extension records. The report's volume `kind` gains
    `fat12`, `fat16`, `exfat`. A FAT12/16 boot sector is accepted only when the
    first FAT entry holds a media descriptor. Not implemented: orphan MFT and
    orphan FAT-directory scans. The `--extended-fs` flag of the first version of
    this work was never released and does not exist.
  - `--html-report FILE` (`scan`; D-129): one self-contained page (no script,
    no network, previews as `data:` URIs, text escaped) with files grouped by
    EXIF camera and day. JPEG and PNG previews; PDFs, CMYK JPEGs and interlaced
    PNGs get placeholders.
  - `--save-session FILE` / `--resume FILE` (`scan`; D-130): the result of
    header discovery is kept and a second look at the same image with other
    second-stage options starts after it (1 GiB image: 0.65 s fresh, 0.06 s
    resumed; `files[]` identical). A session is refused for another tool
    version, image, settings or changed candidate bytes. New warnings:
    `SESSION_RESUMED`, and `SESSION_NOT_SAVED` (exit 3).
  - `--max-fragments N` (`scan`, 2 to 8, needs `--fragment-recovery` and for
    more than 2 also `--validate decode`; D-131): B-06 chains PNG chunk-CRC
    junctions through three to eight pieces. On the synthetic corpus three
    pieces go from 0 to 10 of 16 exact and four pieces from 0 to 9 of 16 (16 of
    16 each with 8 KiB IDAT chunks), with no splice; the failures are chunks cut
    twice. `options.max_fragments` in the report only when above 2. JPEG
    multi-fragment assembly is not implemented (baseline 0 of 54). The default
    stays 2 (D-133): the evidence is our own corpus only.
  - `lazare image SOURCE -o FILE [--map FILE]` (D-132): copy an E01, VHD, VMDK,
    split or raw source to one raw file, zero-filling and recording unreadable
    ranges (`--retries` per sector, `--on-read-error abort`, `--sparse`,
    `--force`), SHA-256 of the image, a JSON map, exit 3 when ranges were
    unreadable, and no partial image under the output name on error or SIGINT
    (exit 4; a third SIGINT exits at once and can leave a `*.tmp*` file). An
    I/O error on an E01 segment file ends the copy (exit 1) when it hits a
    stored chunk; chunks that fail their checksum or inflate are zero-filled.
    One pass, not a multi-pass recovery imager. `open_image_with_read_retries` is the new
    library entry point; `open_image_with_options` is unchanged.
- Terminal UI redesign (D-126, `docs/UI.md`): `lazare scan` now shows a banner
  (terminal only), an aligned run-configuration block, `[HH:MM:SS] [*]` log
  lines, one in-place status line (bytes, percent, rate, ETA, candidates), a
  `[+]` line per carved file, a results table by file type and a footer ending
  with `ending @ HH:MM:SS`. New options: `--no-banner`, `--json` (NDJSON, one
  object per finding on stdout), `--log-file PATH` (plain text, appended),
  `-vv`, and the global `--color auto|always|never`, `--no-color` and `--debug`;
  `NO_COLOR`, `CLICOLOR=0` and `TERM=dumb` are honoured. `--help` is grouped
  into Input, Detection, Output, Display and Misc and ends with examples. A
  fatal error is one `[ERROR]` line plus a `hint:` line. Everything for people
  goes to stderr; the engine, the carved files, the reports and the exit
  statuses are unchanged (24 of 24 `ab_bench.py --matrix` rows identical).
  Dependencies: `anstream` and `anstyle` become direct (already in the tree),
  `terminal_size` is the one new package.
- H-62 (Part Q): schema-2 reports now include
  `tool_info.inflate_backend` (`miniz_oxide 0.9.1 (flate2 1.1.11)`, read from
  `Cargo.lock` at build time) and a unit test pins the current decoder's cut
  on a corrupt zlib stream. The four backend-dependent PNG sizes and the
  structural alternative are recorded in D-114; the default output digest
  `6b40d716…` is unchanged and `zlib-rs` stays rejected.
- H-59 (Part Q): `bench/perf/strace_reads2.py` replaces the split-blind
  `strace_reads.py` and counts `<unfinished ...>` / `<... pread64 resumed>`
  records; its known-total self-test runs unconditionally in the Part O gate.
  `bench/perf/ab_bench.py --matrix` compares 24 option rows against the
  frozen parent (report and tree digest, with two H-47-era exceptions for
  `--max-work-per-candidate 1M` and `--max-memory 16M`), and
  `bench/perf/mk_e01.py` generates a deterministic 64 MiB stored-chunk E01
  plus raw twin so CI always runs an E01 scenario. The
  `--max-work-per-candidate` semantics and the new read ratios are documented
  in `docs/PERFORMANCE.md`; `peak_rss_mib` is renamed `peak_rss_kib` (the
  value was always KiB). No default output, report field, warning or exit
  code changes.
- Q5/Q8/Q9/Q15/Q17 (Part R): the five remaining §9 questions are closed
  (D-96). Benchmark metric definitions, thresholds and the baseline stay
  frozen; VMDK external extents stay off by default and the refusal now names
  `--allow-external-extents`; an Appendix-A mismatch is recorded and
  re-derived with ratios/counts instead of forcing the document's number; the
  VHD sector bitmap keeps `ignore` until a real-tool VHD validates `honour`;
  and a split gap warns with `SPLIT_SEGMENT_GAP`, exits 3 and is never
  zero-filled. Apart from the error-message hint, no behaviour changes.
- H-45 (Part R): hygiene only. The panic-free lints
  (`indexing_slicing`, `unwrap_used`, `expect_used`) now cover `cli.rs`,
  `io.rs`, `util.rs` and `scan.rs` as well as the parser modules; production
  slices are checked and only fixed-fixture tests carry local allows.
  `signatures::analyze` takes a named `AnalyzeOptions` (at-limit and PDF EOF
  mode), the unused PDF marker/generation no-ops are gone, progress-printer
  panics are reported under `--verbose`, and temporary-file cleanup failures
  remain the coded `OUTPUT_CLEANUP_FAILED` warning while also incrementing
  `stats.cleanup_failed` (omitted from JSON while zero, so default reports are
  unchanged). The numeric-cast clippy lints run as a non-gating advisory step
  (203 warnings on this tree); a new test pins the output-limit skipped
  candidate count. No score, emission rule, threshold or existing test
  changed.
- H-44 (Part R): the PDF validator's measured hot paths are now linear, and
  the analyzer, validator and repair loops share the deterministic
  `--max-work-per-candidate` budget. On the measured fixtures a 256,000-object
  decode fell from 27.9 to 0.30 s, and 400,000-token `endobj` / `stream`
  floods fell from 156.1 / 30.6 s to 0.039 / 0.104 s; the repair catalog and
  object-stream lookups are also linear. A 1,000,000-token flood completes in
  0.087 s with the default budget, or stops in 0.036 s with a coded
  `WORK_LIMIT` warning and exit 3 under a 4 MiB budget. P13f and P14 measured
  linear and are unchanged. The E01 chunk cache is capped at 256 KiB as well
  as eight chunks: 32 KiB chunks keep the same reads and peak RSS, while
  4 MiB chunks lower single-threaded peak RSS from 57.7 to 24.9 MiB (4 MiB
  chunks, `--threads 4`, `--max-memory 16M`: 104.6 to 72.0 MiB). PDF `Need`,
  notes and validity are byte-identical on the Appendix-C/A.5 corpus plus
  10,000 seeded mutations (digest `ba5431…34cf5`); no default output changes.
- H-42 (Part R): budget waiters are registered under the mutex, a successful
  reservation no longer calls `notify_all`, and release signals only while a
  waiter is parked (always `notify_all`, because waiters request different
  sizes; the review's `notify_one` sketch can hang). Unreadable-region
  snapshots are sorted with a prefix maximum, so overlap checks are a binary
  search instead of a linear scan per kept file. Repeated warnings are
  collapsed by `(code, type)` with an additive `count` (omitted for a single
  warning), and the JSON report is streamed into its temporary file instead of
  being copied into a second full byte vector. On the 62,169-output fixture
  the JSON-report peak fell from 623 to 530 MiB with an identical `files[]`
  array; the 1,500-output case is 17.3 MiB. No default output changes when
  warnings are unique.
- H-41 (Part R): `--align auto` and `--align cluster` now use the volume's
  real cluster base (`data_start`), the same grid as B-06, instead of the
  volume start. On a FAT32 volume whose data area is not cluster-aligned, a
  file at the true start of a data cluster is now carved by both modes (the
  S-ALIGN case: 0 → 1 file); `--align none` and `--align sector` output is
  byte-identical, and NTFS is unchanged. `--dedupe-hashes` now documents that
  identical B-06 join-vs-join bytes are always collapsed and the flag
  additionally collapses a join duplicating an earlier contiguous carve
  (H-41/L5; no code change).
- H-40 (Part R): repair revalidation now honours `--max-validator-memory`
  (L9), and PNG crop inflation stops at the declared raw size instead of
  accumulating it per inflate step (P15). The `--max-validator-memory` and
  `--max-work-per-candidate` CLI defaults come from the library constants
  (A8). Per §9 Q16, PDF `Validation::Decoded` stays `verified` (object graph,
  xref and page tree, not rendered content), its `validity_reason` is now
  `decoded_object_graph`, and `scan --help` says so; the +10 xref score is
  credited only from the chosen revision (L22/L23). Score and validity of the
  19-file PDF corpus are unchanged; a crafted earlier-revision-only xref scores
  85 before and 75 after.
- H-38 (Part R): `--sync {each,batch,none}` selects the output durability
  policy. `batch` is the default after §9 Q14: up to 256 temporary files are
  flushed concurrently on the worker pool, the batch is renamed, and each
  touched directory is flushed once. `each` keeps the historical per-file
  flush-before-rename order and `none` is an explicit opt-out. The manifest and
  atomic report use the same `publish_file` path and policy, and a failed
  temporary-file cleanup emits `OUTPUT_CLEANUP_FAILED` instead of being
  discarded. Output names, bytes, `SHA256SUMS` and report rows are unchanged;
  the flat output layout is kept.
- H0: archive the external round-2 harness revisions for `b54d722` verbatim as
  `docs/harness-b54d722.md` and `docs/addition-harness-b54d722.md`; the root
  `harness.md` is unchanged.
- H-26: `scripts/test_review_repro.py` pins the review-runner contract (skips,
  failures, XPASS and an installed `qemu-img`) and runs from `scripts/gate.sh`.
- H-04 R2: a rebuilt PDF must contain at least one readable page when its page
  tree declares pages; a zero-page repair is now rejected and stays `partial`
  (D-80). Ordinary decode validation remains unchanged.
- H-04 R1: with `--repair`, the default `--min-score` gate now judges a
  deep-validated repair on the repaired bytes, after the user answered §9 Q13
  "yes" (D-79). `--no-repair-rescore` restores the legacy carved-prefix gate;
  `--repair-rescore` remains accepted as a compatibility no-op. No report field
  or threshold changed.
- H0: `docs/harness-30beaa3.md` records the external harness revision for
  `30beaa3` verbatim; its baseline checks (190/190 tests, golden/docs green,
  one environmental R5 timing deviation recorded under §9 Q9) are in
  `docs/PROGRESS.md`. `dist/` was not rebuilt.
- H0: `docs/harness-5885162.md` records the external harness revision for
  `5885162` verbatim; its baseline checks are recorded in `docs/PROGRESS.md`.
- H-01: report `validity_reason`, `tail_trimmed_bytes`, `aligned`, `nested_in`,
  `sha256_output` and `tool_info.rustc`; new `--verified-only` filter with
  `stats.skipped_verified_only`. Report schema and CSV prefix stay compatible.
- H-04: `--repair` now crops non-interlaced PNG and baseline sequential JPEG to
  the recovered scanlines/MCU rows. Validated crops emit `repair_validated`,
  `recovered_rows`, `total_rows` and `recovered_fraction`; no pixel is invented
  and progressive JPEG/interlaced PNG stay `partial`. Decision D-73 and the
  Appendix C.3 reference script are included; the user confirmed §9 Q12 on
  2026-11-27.
- H-09 reopen: `scripts/jpeg_splice_property.py --assert-max-rate` fails a
  splice-acceptance run when the measured point estimate exceeds a supplied
  bound. The optional assertion does not change the default measurement.
- Part T H-27: `--free-stream` adds an opt-in second pass over one volume's
  free extents (ascending LBA), skips allocated islands, and reports accepted
  files with `source="free-stream"` and translated physical `fragments[]`.
  The default scan, golden D0 and frozen benchmark outputs are unchanged.
- Part T H-30: `--fragment-recovery --validate decode` adds a bounded PNG
  chunk-CRC oracle for two-fragment gaps. Unique deep-validated joins stay
  `verified` and gain `join` provenance; multiple solutions are `suspect` with
  `join_alternatives[]`. Schema 1 and CSV are unchanged; a new fuzz helper
  covers the parser.
- Part T H-28/H-29: `--metadata` adds an opt-in pass over deleted FAT32
  directory entries and NTFS MFT records. It reports exact physical
  `fragments[]`, recovered names/times and additive validation fields, merges
  matching carved rows instead of duplicating them, and never grants
  `verified` from metadata alone. The pass honours normal filters and memory,
  candidate, output and time bounds. Two fuzz targets cover the new parsers;
  default output, CSV and golden D0 are unchanged.

### Fixed

- E01 sets (D-140, from an independent review of D-139):
  - A set of more segments than the process may keep open (about 1000 on
    Linux, 250 on macOS) opens: segments are read through a pool of at most
    64 open files instead of all at once ("Too many open files" before).
  - A segment of another acquisition with the same geometry is refused
    (EWF set identifiers differ) instead of being read silently.
  - A segment whose header number does not match its name, a missing first,
    middle or last segment, and a segment left over after the set's `done`
    section are reported by file name instead of a chunk-count mismatch.
  - An EWF file under another name (`.001`, `.bin`) opens alone with an
    `E01_UNNAMED_SEGMENT` warning; a missing named file says so.
  - `lazare image -o case.E01` refuses when `case.E02` already exists beside
    it, since readers would take that file as segment 2 of the new image.
- An E01 set of ten or more segments opens (D-139). The reader decoded the
  two characters after the first letter of `.E01` as base 36, so `.E10` stood
  for segment 36 and the set stopped at `.E09`. It now follows the EWF naming
  of libewf, EnCase and FTK Imager: `.E01` to `.E99`, then `.EAA`, `.EAB` ...
  `.EZZ`, `.FAA` ... `.ZZZ` (lower-case sets such as `.e01` or `.s01` keep
  their case); any segment of the set can be named.
- `lazare info` and `lazare image` now show the banner on a terminal like
  `scan`, and take `--no-banner` (D-138).
- Review of the D-134 branch (D-135):
  - A FAT12/FAT16 image cut short (a partial acquisition) was typed from the
    clusters left in the file, so a truncated FAT16 volume could be read as
    FAT12. The FAT width now comes from the boot sector's own count; the
    clamp to the file only limits what is read.
  - `scan` wrote a session, report or log over its own input image when given
    the same path (or a hard link to it), destroying the evidence while still
    finishing normally. Such a path, and two outputs that name the same file,
    are now refused before anything is written.
  - An HTML report decoded a preview of any size a small JPEG or PNG claimed
    (a progressive JPEG header or a deflate bomb could ask for gigabytes). One
    preview decode is now bounded by `--max-validator-memory`, never above
    `--max-memory`, and by the size of the data it came from.
  - `--resume` with a lower `--max-candidates` than the session holds carved
    more candidates than a fresh scan would; it is now refused with a message.
  - The exFAT/FAT32 backup boot sector was used by detection but not by the
    deleted-entry pass, so a volume whose sector 0 was overwritten lost its
    deleted names; both passes now take the same boot sector.
  - An empty partition before an NTFS volume could borrow the NTFS backup
    boot sector beyond its own end. A backup is now looked for only inside
    the volume, and an NTFS copy must point back at itself.
  - `--on-read-error abort` stopped at the first failing read without the
    sector retries, and recorded the whole failed read as unreadable; it now
    retries each sector and stops at the first one that still fails.
- `lazare image \\.\PhysicalDrive2` (and any Windows disk or volume) failed with
  "cannot stat image ... Incorrect function" (D-136). The device's length and
  logical sector size now come from the device, and every read is aligned to
  that sector (512 or 4096 bytes); retries re-read whole device sectors.
  Cross-compiled and unit-tested against a simulated strict device; not yet
  run against a real Windows disk.

- NTFS `--metadata` (D-133): the rules for non-resident files misjudged every
  ordinary deleted file. They read the allocated size (offset 0x28) as the
  starting VCN and compared the parent's sequence number with the file's own,
  so each file carried `unsupported_mft_feature` and `parent_sequence_mismatch`
  and the run a `METADATA_UNSUPPORTED` warning: 30 of 30 and 20 of 20 files on
  the two NTFS benchmark images. The starting VCN is now read at offset 0x10 and
  the parent is compared with its own current sequence number; the notes and the
  warning are gone for those files, the recovered files, their hashes and the
  exit status (0) are the same, and the timing is unchanged (0.243 s and 0.239 s;
  0.403 s and 0.403 s). Extension records are no longer reported as files of
  their own.
- H-47 follow-up (D-127): the PDF `smart` selection no longer depends on how
  much of the image was read when the footer was judged. A `%%EOF` that follows
  64 or more bytes which are no revision (stray text, another file's tail) is
  not part of the document, in a short window or a long one. Before, the same
  bytes were carved with that later footer or without it depending on where the
  64 KiB carve window happened to end: one stray-text case came out 258 bytes
  longer when its first revision ended at the window end, and as the first
  revision alone when it ended 2 to 200 bytes before it. Three smaller members
  of the same family are closed: more than 64 blank lines between a footer and
  its update hid the update (a window ending inside it carved the first revision
  only), a window that ended before the 64-byte revision window was shown was
  judged final, and an object-less first revision was rejected before the guard
  could ask for the update that followed. The note counts the footers that
  belong to the document (`1 %%EOF candidate(s)` where it said 2). With
  `--fragment-recovery`, a PDF carve that ends at a footer another `%%EOF`
  follows (within 64 KiB, the candidate's extent and the next `%PDF-`) is handed
  to B-06 as a carve with two footers was, so interleaved PDFs are still
  stitched. That look reads up to 64 KiB past each PDF carve (+0.15% to +3.5%
  bytes read in the `--fragment-recovery` runs measured) and does not run in a
  default scan. A default scan read the same bytes as before on two FAT32
  benchmark images and on two 64 MiB images of corpus PDFs, and 4.6% more on an
  image of 48 PDFs whose first revisions end near the 64 KiB window end, where
  the verdict now needs the 64 bytes after the footer and the window grows once
  more. On a synthetic volume of 326 PDFs where one in ten is an incremental
  update, B-06 can now reach its default work limit (`FRAGMENT_CANDIDATE_LIMIT`,
  exit 3; `--max-frag-candidates` raises it) where it used 977 of 1,024 units,
  because two adjacent intact copies are no longer replaced by a false
  `verified` join. This is the property test
  `sampled_final_prefix_verdicts_are_stable` that failed twice in CI; the value
  change is limited to that input shape (the corpus and the 10,000 mutations of
  the pre-H-47 differential are identical), and `--pdf-eof first` and `last` are
  unchanged.
- H-53 follow-up (D-116, D-120): a `--repair` whose rebuilt file is larger
  than `--max-memory` no longer leaks its carve permit (the scan then hung on
  its next reservation and neither `--time-budget` nor SIGINT could end it)
  and no longer drops the file: the repair is declined and the file is carved
  unrepaired with a `repair reason:` note, like every other repair failure.
  This replaces the `CANDIDATE_SKIPPED_BUDGET` skip (exit 3) of D-104 clause 3.
- H-60 follow-up (D-122): a third SIGINT/Ctrl-C now exits 130 at once (no
  report, `*.tmp*` files may remain), and the second and third print a notice.
  Since H-60 no number of Ctrl-C could end a run blocked where no stop check
  runs (a read of a hung mount or pipe, a stalled flush). The README exit-code
  table gains the missing 130 row and no longer says a second signal exits
  immediately.
- H-60 follow-up (D-123): the exit status after two SIGINTs no longer depends
  on whether the second landed before or after a single post-scan sample. It
  is decided after the report is written: 130 for a second signal, else 4, 3
  or 0 as before. Two signals sent while the report was being written used to
  exit 0 (or 4); they now exit 130.
- H-55 follow-up (D-125): a SIGINT or an expired `--time-budget` that lands
  while an E01 is still being opened no longer exits 1 with `error: opening
  the EWF image was interrupted`. It exits with the status of the stop (4 for
  one SIGINT, 130 for two, 3 for the budget) and prints that nothing was
  scanned and no report was written. The README exit-code section says so.
- H-22 follow-up (D-124): the five `#[allow(clippy::too_many_arguments)]`
  that H-44 and H-56 had re-introduced were replaced by parameter structs
  (`DetailInputs`, `XrefView`, the existing `WriteCtx`), and `scripts/gate.sh`
  now fails on the attribute, because an item-level allow overrides the `-D`
  flag that used to guard this. No behaviour change; the default digest is
  unchanged.
- H-58 follow-up (D-117, D-121): directories lazare creates (the output
  directory, its missing parents and per-volume sub-directories) are made
  `0755` before the umask instead of `0777`, so a default run under the
  user-private-group `umask 002` (Debian, Ubuntu, Kali, Fedora) no longer
  creates a `0775` directory that trips its own `OUTPUT_DIR_INSECURE` warning
  (22 of 24 identity-matrix rows differed on `warnings`). The warning rule is
  unchanged: any group or world write bit on a directory the caller chose.
  A directory lazare used to create group-writable under `umask 002` is now
  `0755`; a team that relied on that must pre-create the directory.
- H-55 follow-up (D-118): the 2^26-chunk E01 cap applies only to a caller with
  no byte budget; `--max-memory` bounds the chunk table, so images above 2 TiB
  open once enough memory is allowed.
- H-47 follow-up (D-119): the PDF partial-revision guard judges the window
  end, not the first 64 bytes of the tail, which removes a 2x read
  amplification and a missed cut header after long whitespace.
- H-56 follow-up: the Windows cross-build is warning-free under CI's global
  `-D warnings` setting. `rustix` is now a Linux-only dependency and the
  non-Linux `--sync batch` path explicitly ignores the directory argument;
  the shipped Windows binary is built from a clean `cargo build`. No
  behaviour change.
- H-39 (Part R): `--fragment-recovery` now bounds its B-06 footer index and
  working memory instead of collecting every footer in the image. The footer
  list keeps the earliest `min(4 × max-frag-candidates, 8192)` hits per type,
  is charged to `--max-memory`, and stops at the last head's usable window; the
  per-footer tail probe is cached once per cluster from the existing 64-byte
  classification read, the filler join pool is an exact bounded top-K heap, and
  the kept-file gap/multi-footer probes are capped and stop-checked. The A.5
  192/384/768 MiB footer peaks fall from 158/287/541 MiB to a flat 92/93/93 MiB,
  the 192 MiB tail-probe case finishes in ≈1.3 s without
  `FRAGMENT_TIME_LIMIT` (was 41.7 s), and the sparse 8 GiB case drops from
  23.5 s with the limit hit to 5.7 s. The A.4 B-06 fixtures and the gap matrix
  produce byte-identical joins and hashes, so no scoring, threshold or default
  changed.
- H-43 (Part R): unreadable filesystem metadata is now reported as unknown
  instead of being turned into empty data. The five I/O `unwrap_or_default()`
  sinks (FAT32/NTFS deleted-file heads, NTFS `$Bitmap`, and both partition-table
  reads) use the `--on-read-error`-aware `MetadataReads` helper and record an
  `UNREADABLE_REGION`; the other 24 sites are classified as formatting, slice
  or `Option` uses in `docs/PROGRESS.md`. A failed NTFS `$Bitmap` now marks the
  row `allocation_state_unknown`, omits `overwritten_clusters`, and never claims
  zero overwritten clusters. The FAT32 head length is clamped to the readable
  prefix before reading, and a truncated NTFS head keeps its row with a
  `metadata_head_unreadable` note. PDF xref streams now require
  `payload.len() >= entries x stride` and default `/W[0] = 0` to type 1;
  a short payload is `partial`/`suspect` instead of `decoded`. Default scans,
  scores, output names and golden D0 are unchanged.
- H-36 (Part R): evidence containers now apply the read-error policy
  consistently. VHD and VMDK reads are wrapped like raw/split reads; a
  compressed E01 chunk whose zlib stream ends early records its decoded-prefix
  tail instead of leaving silent zeroes. A split image with a missing middle
  segment emits `SPLIT_SEGMENT_GAP`, reads only the segments before the gap and
  exits 3; it never guesses the missing size or concatenates later segments.
  Unreadable ranges merge on a stable offset-free key with the first full error
  text in the additive optional `detail` field, `--max-stdin-bytes u64::MAX` is
  a typed error instead of an overflow panic, and VHD allocated-block reads are
  clamped to the declared disk size. The new `--vhd-sector-bitmap
  ignore|honour` option implements the VHD sector bitmap behind an explicit
  opt-in; the default stays `ignore` pending §9 Q15. Complete split sets,
  default raw scans, scores, output names and golden D0 are unchanged.
- H-34 (Part R): when `--time-budget` expires or SIGINT arrives during the
  scan pass, `bytes_scanned` now reports only finished scan tasks and
  `throughput_mib_s` equals `bytes_scanned / duration`, instead of claiming the
  whole image. A run that completes the scan pass keeps full coverage even if
  carving, fragment recovery or writing is stopped later. `TIME_LIMIT`,
  `nondeterministic_stop`, exit 3 and every report key are unchanged.
- H-35: NTFS `--metadata` record provenance now follows the `$MFT` runlist
  instead of reporting the volume start plus the record's offset inside the
  MFT; `offset`, `lba`, output names and the physical provenance fallback are
  correct on every NTFS volume. The scan is bounded by the `$MFT` size and the
  byte budget rather than `max_entries`, so records beyond 4,096 are examined.
  Read/fixup failures emit `METADATA_MFT_SKIPPED`, records beyond the byte
  budget emit `METADATA_MFT_LIMIT` (both exit 3), and the `METADATA` summary
  reports `$MFT records: X scanned, Y skipped, Z unscanned`. No JSON `stats`
  key or default-scan output changed; FAT recovery is unchanged.
- H-26: `review_repro.py` scenario X17 no longer fails the gate when `qemu-img`
  is installed; the deterministic Rust regression remains authoritative. Skip
  counts are reported as `N skipped`, and `LAZARE_REQUIRE_IMAGES=1` passes
  `--require-all`. No scenario assertion, xfail entry or product behaviour
  changed.
- H-04 item 0: `--repair` now runs the deep validator in both
  `--validate structure` and `--validate decode` modes and rejects
  `Unverified`. A rebuilt file that cannot be proved stays `truncated`/`partial`
  with its bytes unchanged instead of being labelled `repaired` on a structural
  proof. Recoverable mid-stream cuts are cropped rather than grey-filled.
- H-01: `--verbose` prints each carved-file line exactly once and honours
  `--quiet` (the duplicate pre-write line is gone).
- H-02: candidates withheld by `--min-score` now produce a single aggregate
  `BELOW_MIN_SCORE` warning with the count and first offsets, instead of being
  silently discarded. The warning is not an incomplete-run condition and the
  default emission policy is unchanged.
- H-04: document PDF xref/trailer rebuild and PNG/JPEG crop repair (§9 Q11 user
  decision and D-73), including the unsupported progressive/interlaced variants;
  an unvalidated repair still leaves the carved bytes unchanged.
- H-17: document the supported B-06 gap classes and the precision-over-recall
  decision; `scan --help` now states that random/high-entropy gaps are not
  joined. No join behaviour, default, threshold or frozen result changed.
- H-23: README's test count and per-binary breakdown are generated from
  `cargo test -- --list` and checked by G9; missing historical `/tmp/opencode`
  logs are marked **not archived** in `docs/VALIDATION.md`.
- H-22: all `#[allow(clippy::too_many_arguments)]` attributes were removed in
  favour of local stage/parameter structs. A pure refactor with no test edits;
  golden output is byte-identical, G8 is green and clippy reports no line-count
  findings.
- CI: install pinned Pillow for the H-04 image-oracle tests and locate it via
  `python3`, `python` or `py -3`, so hosted runners do not fail the crop tests
  when the imaging library is absent. No tool behaviour or benchmark result
  changes.
- H-09 reopen (external `/home/kali/harness.md`): re-measured 3/4,000 accepted
  baseline JPEG splices (rate 0.0008), meeting that harness's point-estimate
  `<= 0.1%` rule, and pinned progressive JPEGs to `unverified` rather than
  letting an unsupported strict-scan result fall through to `decoded`. Evidence:
  `docs/baseline/jpeg_splice_h09_reopen.txt` and
  `tests/jpeg_unsupported_validation.rs`. The repository's stricter
  R2-03/D-67/H-18 Wilson upper-bound target is still unmet (0.0022), so repo
  H-18 remains PARTIAL; no default, threshold or benchmark figure changed.
- G9 documentation check: `bench/render_docs.py` now disables cargo colour and
  strips ANSI codes when parsing `cargo test -- --list`, so CI's global
  `CARGO_TERM_COLOR=always` no longer hides the test-count lines. CI failure
  annotations also report the first differing generated line.

### Changed

- Release automation: a `v*.*.*` tag now builds six archives
  (`x86_64-unknown-linux-gnu` against glibc 2.28, static
  `x86_64-unknown-linux-musl` and `aarch64-unknown-linux-musl`,
  `x86_64-pc-windows-msvc`, and both Apple targets), publishes them with
  `SHA256SUMS`, build-provenance attestations, `install.sh` and an amd64
  `.deb`. A `workflow_dispatch` run with `publish=false` builds the six
  archives and the amd64 `.deb` without creating a release. Release binaries
  use fat LTO and stripped symbols.
- The static Linux archives use `mimalloc` on musl only. The 0.0.4 musl build
  failed X23 (2.452 s default vs 1.048 s single-thread, 2.34x) and R5
  (5.020 s); with `mimalloc` the same controls pass and X23 parallel carving
  is faster than `--threads 1`. The committed `dist/` Linux binary remains the
  glibc-linked build documented in `dist/README.md`.
- Default scan types (D-141): a scan with no `--types` now checks every
  supported signature (JPEG, PNG, PDF, DOCX, XLSX and SQLite) instead of only
  JPEG/PNG/PDF; `--types` still narrows the set, and the run configuration
  lists the effective list. The banner's format row now reads `multi-format`
  instead of `JPEG · PNG · PDF`. A deleted-entry extension guess still uses
  only headers that name their format, because DOCX and XLSX share the ZIP
  magic (D-137).
- Filesystem detection (D-133): FAT12, FAT16 and exFAT volumes, bare or in an
  MBR/GPT, are recognised by `info` and `scan`. In `auto` mode they are scanned
  like FAT32 and NTFS, `unallocated`, with exit status 0, where earlier releases
  fell back to a raw scan of the whole image with `FS_DETECTION_FAILED` and exit
  status 3; on a 16 MiB FAT16 image with four deleted files and one live file the
  scan now reports the four deleted files (the live one only with `--mode raw`,
  which returns the same five files as before, now with a `RAW_SCANS_ALLOCATED`
  notice and exit status 0). `info` exits 0 for these volumes instead of 1. A volume whose primary boot sector is
  unusable is identified through its backup boot sector (`FS_BOOT_BACKUP_USED`).
  `--no-fs` is unchanged and skips detection. The "no filesystem" errors keep
  their first words and add "(FAT12/16 and exFAT were tried too)". Images that
  held no supported filesystem before (`DeletedImage.e01`) are scanned as before.
- Terminal UI (D-134): the new design of `ui-artifacts.zip`. On a terminal the
  banner is a carving window (`FF D8 FF` ... `FF D9`) around a block-letter
  name, drawn with block and box-drawing characters; headings and the status
  line are green, frames, timestamps and offsets gray, warnings yellow (the
  16 basic ANSI colours only); a gray `TYPE OFFSET SIZE VALIDITY FILE` header
  precedes the first finding; heading rules are as wide as the results table
  (78 columns); the run-configuration block drops `Version` and `Started` when
  a banner shows them and ends in a blank line; the summary colours `Status`
  and `Recovered` and ends in a gray rule. The window banner appears only on a
  terminal that is known to draw it (UTF-8 locale on Linux/macOS; Windows
  Terminal, VS Code, ConEmu or Git Bash on Windows) and 59 columns or wider;
  `cmd.exe` and classic PowerShell consoles, non-UTF-8 and East Asian locales,
  `TERM=dumb` and every pipe get the previous ASCII banner (`NO_COLOR` only
  removes colour: a UTF-8 terminal with it still gets the window banner). The
  banner's last row says `FAT/exFAT · NTFS` where the design said
  `FAT32 · NTFS`. A pipe, `--json` and the `--log-file` keep the plain layout
  (60-column rules, `Version`/`Started` rows, no header): against the D-126
  binary their text is identical, and so is `--color always` once the colour
  codes are removed. The colours of `[*]` (blue to gray), `[-]` (dim red to
  gray) and the offset (cyan to gray) changed. No flag was added; the engine,
  the reports and the exit statuses are untouched.
- Terminal UI (D-126): the scan summary and the "JSON report:" / "CSV report:"
  lines moved from stdout to stderr, so stdout carries only command output and
  `--json`; `-q` now means findings, warnings and errors (warnings stay, exit
  status 3 depends on them); a `[+]` line is printed for every carved file at
  every verbosity instead of the first 20, in a new format (type, offset in
  hex and decimal, size, validity, name; the score stays in the reports);
  `-v` lists rejected candidates as `[-]` lines and is a counting flag (`-vv`
  adds offsets and signature matches); a fatal error is
  `[HH:MM:SS] [ERROR] <message>` plus `hint:` instead of `error: <message>`;
  the one-line `Lazare x | image ... | mode ...` header is replaced by the
  configuration block (its first row is `Version`); the summary gains a first
  `Status` row (`finished`, `incomplete` or `interrupted`), its `Filtered` row
  lists only the filters that removed something, and the results table headers
  read `STRUCT` and `SIZE` and end with a total row. Update scripts that read
  the old stdout summary or the old `[+]` fields.
- H-63 (Part Q): the SIGINT state moved verbatim to `src/scan/interrupt.rs`
  (re-exported as `scan::Interrupt` / `scan::install_interrupt_handler`), the
  `FileType`, `ScanMode` and `PdfEofMode` variants now have real `--help`
  descriptions, and the docs state that the E01 chunk table, per-thread
  inflate buffers and allocator overhead are outside `--max-memory`, plus the
  Rust 1.100.0 build/test/lint pin. No output, budget accounting, warning or
  exit-code change; the remaining H-63 module splits and repository debt are
  recorded as open (D-115).
- H-61 (Part Q): no performance change adopted. The fused first-byte
  discovery (`memchr3`) and the parallel 64-file staging window were built,
  passed the identity tests and measured 0.78×/0.84× and 0.91× against the
  pre-change binary on the raw 4-thread `--sync none` A/B, so both were
  reverted; the pre-change tree already scales 0.573× from 1 to 4 threads.
  The measurements and the required overlap-with-carving direction are
  recorded in D-113 and `docs/PERFORMANCE.md`.
- H-38 (Part R): header discovery now reads the image once instead of once to
  count and again to scan. Each task keeps at most 4,096 candidate hits (charged
  to `--max-memory`); quotas are still assigned in task order, and only a task
  whose quota exceeds its stored list is re-read. On the A.5 256 MiB / 3,000
  JPEG fixture chunk reads fall from 504.0 to 252.0 MiB (total 691.7 → 439.7
  MiB) with `--max-candidates` selection and `--threads` determinism unchanged.
  Output parents are created once per distinct directory and POSIX rename
  replaces the file without a preceding `exists()`/`remove_file()`, so `mkdir`
  falls from 3,001 to 2 calls and `statx` from 6,005 to 6. Output names, file
  bytes, `SHA256SUMS`, report rows, golden D0 and thresholds are unchanged.
- H-37 (Part R): region flattening and free-stream lookup are now linear.
  `flatten_regions` keeps one coverage end instead of subtracting every prior
  extent, `extent_id` uses a binary search on the sorted scan plan,
  `FreeStreamSource` stores extent prefix sums for a stateless
  `partition_point` lookup, and each FAT is read once while parsing and shared
  with the metadata pass. On the C.6 20k-run image the scan drops from 17.374 s
  to 0.373 s and the 40k/20k ratio from 4.19 to 2.03. `regions[]` rows and
  order, `--max-regions` semantics, default scans, scores, output names, CSV,
  golden D0 and schema 1 are unchanged.
- Prebuilt Linux and Windows binaries were rebuilt from `2ec0e1956cec` so the
  committed `dist/` artifacts include the H-09 fix. Both report
  `tool_info.commit = 2ec0e1956cec`; `dist/SHA256SUMS`, `dist/README.md` and the
  environment note in `docs/PROGRESS.md` were refreshed. No source behaviour
  changed in this rebuild.

### Removed

- The obsolete tracked `harness.md` (the `e611f48` baseline revision) was
  removed from the repository. The current remediation harness stays a local
  file at the repository root and is now ignored, so it cannot be committed
  accidentally; the archived `docs/harness-*.md` revisions are untouched.


## [0.0.4] — 2026-11-23

### Added

- R2-04/H-04: `scripts/check_dist.sh` verifies committed `dist/` checksums,
  version, `tool_info.commit` ancestry and source diff; wired into
  `scripts/gate.sh` (stale dist skips outside CI, fails in CI). CI executes
  committed Linux musl and Windows dist binaries.
- R2-09: archived current-HEAD CI run JSON/jobs for public status evidence and
  recorded job-log 403 limitation (status/conclusions/annotations only).

### Fixed

- R2-01/H-12b: scan work is planned lazily from resolved extents in bounded
  batches. A container-declared 512 TiB `ZERO` extent no longer allocates a
  per-chunk task vector before the time budget or interrupt can be checked;
  totals and regions are computed arithmetically. Output bytes, order and
  work-unit budgets are unchanged.
- R2-02/H-15: scan count/scan/carve workers reuse per-worker scratch buffers
  via `map_init`; carve growth still drops buffer and releases its
  memory-budget permit before reserving a larger buffer. Retained carve scratch
  is capped at 1 MiB. No allocator change.
- R2-11/H-11: `src/image/{mod,e01,split,vhd,vmdk}.rs` deny
  `clippy::indexing_slicing`, `clippy::unwrap_used` and
  `clippy::expect_used`; production hostile-field access uses checked helpers.
  Test modules and the hidden fixture builder keep justified `#[allow(...)]`.
- CI: X05 time-budget flood hardened for fast CI runners.

### Changed

- R2-03/H-18: decode-mode baseline JPEG validation adds a conservative
  content-continuity seam check (D-67, supersedes D-45 disclosure-only
  closure). Spliced/flat-seam files may now be labeled `partial`/`suspect`
  instead of `decoded`/`verified`; benign fixture status/score/bytes unchanged.
  Clean control 1000 generated baseline JPEGs: 0 false suspects. Eval splices
  2/3997 verified (Wilson 95% upper 0.182%, above 0.1% target). **Accepted
  PARTIAL for 0.0.4 release by user decision (2026-11-23, option A)**; aggressive
  continuity heuristic authorized as measured follow-up prototype.
- R2-06: reconciled status narratives; extended `scripts/check_status.py` with
  CI-run contradiction and current-gate test-count checks.
- R2-07: replaced placeholder API doc comments in `src/fs`, `src/image`,
  `src/lib.rs`, `src/scan.rs`, `src/signatures`. `src/scan.rs` split deferred
  (risky; G7 proof required).
- R2-08: re-ran X19/X20/R7/R8 with available real tools/images (PASS);
  recorded SKIPPED reasons for missing ewfacquire/ewfexport/qemu-img/qpdf/pdftoppm/wine64/libewf-real, fuzz real-seed rerun, and coverage ratchet rerun.
- Repository GitHub references updated to `logosnexus`.

## [0.0.3] — 2026-11-22

### Added

- B-04 read-only evidence sources behind `ImageSource`: concatenated raw
  segments, classic EWF-E01 (compressed and Adler-32 chunks), fixed/dynamic
  VHD, flat/sparse VMDK extents, and stdin via a temporary spool.
- `--input-format auto|raw|split|e01|vhd|vmdk|stdin` for `info` and `scan`;
  `IMAGE` may be `-` to read stdin.
- Seven fixture-based tests in `tests/evidence_formats.rs` verify byte-for-byte
  reads, stable source identity for disk-backed containers (no false
  `IMAGE_MODIFIED`), stdin report identity, and H-25 logical/physical size
  reporting for compressed E01 and VMDK containers.
- B-06 bounded bifragment gap carving behind the opt-in
  `--fragment-recovery` flag, with `--max-gap`, `--max-frag-candidates` and
  `--frag-time-limit`. Accepted stitches are `verified` and add `source="bgc"`,
  optional `fragments[]`, `fragment_checks`, `confidence` and an additive
  `alternatives` count to the JSON report. Schema 1 strips `alternatives`; CSV
  appends it as an empty trailing column for non-stitches, preserving the
  existing column prefix.
- Five `tests/fragment_recovery.rs` tests cover the S12-style interleaved
  `[A1][B1][A2][B2]` scenario for JPEG, PNG and PDF, rejection of invalid
  B-06 limits, and the deterministic work-unit and wall-clock limit paths.
- `--max-validator-memory` (default `256M`) bounds the working memory claimed
  by one decode validator (H-05/H-06). `--max-decode-bytes` remains as a
  visible alias; the effective value is recorded in report schema v2 as both
  `options.max_validator_memory` and the legacy `options.max_decode_bytes`.
  Schema 1 is unchanged.
- Report schema 2 adds `unreadable_regions[]` with the offset, length and reason
  for each source range that could not be read. Outputs overlapping such a
  range are labelled as not verified; `skip` drops them and emits
  `CANDIDATE_SKIPPED_UNREADABLE`.
- `--on-read-error abort|zero-fill|skip` controls how unreadable bytes from an
  evidence source are handled; the default is `zero-fill`. `--max-stdin-bytes`
  and `--spool-dir` bound and locate the temporary stdin spool file.
- H-16: every report file carries authoritative `validity` and structured
  `checks[]` (`{name, ok, note}`), with `ok` allowed to be `null` for checks
  that were not performed or are unsupported. CSV, console, summary counts and
  manifest comments show the same label.
- H-17: PNG decode validation emits a structured `chunk_crc` check for every
  chunk whose stored CRC disagrees with the recomputed value.
- H-19 stage 2: `--validate decode` runs a bounded PDF structural validator for
  classic xref tables, xref streams, `/ObjStm` catalogs, `/Prev` chains,
  `/Size`, `/Encrypt` and direct stream lengths. Results are exposed through
  the existing `checks[]` array.
- H-21: report schema 2 adds optional per-file `sha256_original`, the hash of
  the bytes read before a revalidated repair changed the output. CSV appends it
  after `validity`; schema 1 omits it.
- H-22: a read-error `abort` now writes a schema-2 partial report with the
  recorded unreadable ranges, `UNREADABLE_REGION` and `READ_ABORTED`, then exits
  1. The report contains no carved files because the run stopped before a
  complete candidate set existed.
- H-25: report schema 2 adds `input.logical_size`, `logical_size_after`,
  `physical_size`, `physical_size_after`, `format` and `files[]`. Legacy `size`,
  `size_after` and schema 1 are unchanged.
- H-26: unparsable partitions emit `VOLUME_PARSE_FAILED` with the partition
  index, byte offset and parser reason. Schema-2 `regions[]` adds
  `may_contain_allocated`, true for the raw fallback region of a parse failure.
- H-27: `--max-regions` (default `4096`, `0` = unlimited) controls how many
  detailed `regions[]` rows are kept. Schema 2 adds `options.max_regions`,
  `regions[].extent_id`, `regions[].summarized` and the additive `mixed` region
  kind. Regions are generated from the scanner's actual read plan.
- H-28: `ctrlc` 3.5.3 installs a cooperative SIGINT/Ctrl-C handler for `scan`.
  Schema 2 gains `interrupted: true` and an `INTERRUPTED` warning on an
  interrupted partial report; a second signal exits 130.
- H-32: `bench/results/EVIDENCE.md` and `EVIDENCE.sha256` list 47 artefact
  digests, with a prepared `evidence-bundle-0.0.2.tar.gz` for user publication.
  `bench/lockbox.log` is a labelled reconstruction, not an independent log.
- H-31: `scripts/check_status.py` reconciles every A-xx/B-xx/C-xx/D-xx and
  H-xx row between `docs/PROGRESS.md` and `docs/REVIEW_RESPONSE.md`, and runs
  from both `scripts/gate.sh` and a dedicated CI job.
- H-30: G8 now compares measured medians with the committed performance
  baseline; `scripts/perf_gate.py --strict` makes a relative regression fail,
  while the default gate reports it without failing on noisy shared runners.
  G9 generates the README scan flag table from `lazare scan --help`
  (`bench/render_docs.py`). CI adds
  full-gate, repro, fuzz-smoke, musl, packaged-Windows and SBOM jobs.

### Changed

- H-34: long functions were split into behavior-preserving helpers so no
  non-test function exceeds 120 lines. Public API items are documented and
  pedantic lint stage 1 is enabled; numeric-cast and API-ergonomics stages are
  deferred rather than blanket-allowed. No scan behavior, warning, score or
  output changed.
- H-33: the unsourced README speed sentence was replaced by a reference to the
  generated timing table; the CFReDS Pillow wording now says the files were
  structurally parsed, not verified (see `validity`); the README tree lists
  `fuzz/`; `docs/REPORT.md` retains its published figure with an honesty note.
- H-32: `docs/VALIDATION.md` cites the evidence manifest and labels historical
  figures without retained raw artefacts as author-reported; no lockbox result
  or published benchmark was regenerated.
- H-31: overstated guide statuses were relabelled PARTIAL and the two status
  tables were consolidated; no CLI, JSON/CSV or benchmark behavior changed.
- H-30: `scripts/gate.sh` is now the single G0-G9 entry point and also runs
  coverage at 70%, a 13-target fuzz smoke and the benchmark smoke. CI runs fuzz
  smoke on push/PR and executes the packaged Windows and musl binaries. The X15
  runtime control uses the median of nine paired B-06/plain ratios after one
  discarded warm-up pair instead of independently sorted medians; this changes
  only test measurement, not scan behaviour.
- H-08: `--max-memory` now bounds concurrent working buffers instead of the
  cumulative size of carved output. Carving keeps source ranges, analysis and
  digests; the write stage re-reads each output from the read-only source,
  verifies its SHA-256, and emits `SOURCE_CHANGED` with exit 3 on a mismatch.
  A candidate whose own buffer requirement exceeds the budget is skipped with
  `CANDIDATE_SKIPPED_BUDGET`; all budget events produce a report rather than an
  exit 1 with no output.
- Auto-detection selects a container from magic bytes and segment naming;
  explicit `--input-format raw` remains available. Ordinary raw images still
  use the unchanged `RawFile` path, so frozen benchmark behavior is preserved.
- H-25: stdin reports `input.unchanged: null` instead of `true`; disk-backed
  sources keep the boolean value. No carve behavior, score, emission or output
  name changed.
- H-26: a degraded scan now exits 3 instead of silently finishing with exit 0;
  `info` still exits 1 when no volume can be selected but names the recognised
  boot sector and failed metadata. S8/S8b still do not abort.
- H-27: `regions[]` is now a disjoint, sorted coverage map of the whole image,
  built from the same extents the scanner reads. Real free extents, their
  allocated complement, gaps and unsupported partitions are reported with
  exact `bytes_scanned` accounting. Summarisation never changes coverage.
- H-28: SIGINT/Ctrl-C no longer kills the process. The first signal requests a
  cooperative stop, completed outputs remain, and the run exits 4 after writing
  its partial report; the documented exit code is now implemented.
- Updated test count to 131. Re-measured line coverage after R-01/R-02 is
  4456/6391 lines = 69.72%; the honest CI/local floor remains 60%.
- E01 read errors now follow `--on-read-error`; the default changed from
  failing the whole run to zero-filling the affected chunk and recording it.
  Use `--on-read-error abort` for the previous behaviour. Chunk sizes declared
  in an E01 header are capped at 64 MiB before allocation.
- H-22: raw and split image reads now use the same read-error policy. A failed
  request is retried one 512-byte sector at a time; good sectors are retained,
  bad sectors are zero-filled or recorded for `skip`/`abort`. VHD and VMDK keep
  their container-specific error semantics.
- H-16: default `structure` rows are now labelled `structural` and printed as
  "content not checked" rather than presented as complete/verified. Scores,
  emission decisions and legacy `validation`/`status` values are unchanged.
  The B-06 check-count field is serialized as `fragment_checks` so `checks` can
  be the structured array; schema 1 omits all additive validity fields.
- H-17: a PNG chunk-CRC mismatch is now `validation=partial` and
  `validity=suspect` in both structure and decode modes. The file and its
  historical score are unchanged. Decode mode sets `validated_bytes` to the
  contiguous prefix ending at the last chunk with a good CRC instead of zero.
- H-18: decode mode no longer labels unsupported JPEG strict-scan variants as
  `decoded`; they are `unverified`/`structural`. The residual accepted-splice
  rate for self-consistent baseline tail swaps is disclosed in
  `docs/baseline/jpeg_splice_v0.0.2.txt`; no clean-file-breaking heuristic was
  added. Scores, emission and clean baseline labels are unchanged.
- H-19 stage 2: a PDF whose implemented structural checks pass is now
  `decoded`/`verified` instead of always `unverified`/`structural`; a failing
  xref, catalog, stream-length or `/Prev` check is `partial`/`suspect` and the
  file is still written. Unsupported or budget-limited checks remain
  `unverified`/`structural`. `validated_bytes` stays zero for PDF because the
  checks are structural, not a contiguous payload decode. Scores, emission,
  output names and report schema are unchanged.
- H-21: `--repair` now rebuilds a bounded classic xref/trailer for truncated
  PDFs and appends the real footer for JPEG/PNG, then revalidates the result.
  Only a revalidated output is `repaired`; a failed attempt keeps the original
  bytes with `truncated`/`partial` and the exact note
  `repair attempted, not validated`. A `repair` check records the outcome, and
  a repaired row never counts as exact.

### Fixed

- R-01: `--max-memory` is now enforced as a blocking budget on concurrent
  carve, B-06 join and write buffers. Carving keeps source ranges, analysis and
  digests; the write stage re-reads and verifies each output. See the H-08
  entry below for the final semantics.
- Added `--max-candidates`, `--max-work-per-candidate`, `--max-output` and
  `--time-budget` to bound header floods, per-candidate analyzer/validator
  work, cumulative output and wall-clock time. Work-unit excess emits
  `CANDIDATE_LIMIT`/`WORK_LIMIT`/`OUTPUT_LIMIT`; the wall-clock safety net
  emits `TIME_LIMIT` and sets `nondeterministic_stop: true`. All produce a
  partial report and exit 3. Report schema 2 records the new limits and stop
  flag; schema 1 strips them.
- H-10: candidate analysis/validation and B-06 join attempts now contain
  panics, record `internal_errors[]` with offset/type/message, increment
  `stats.internal_errors`, emit `CANDIDATE_PANIC` and exit 3 while continuing
  other work. Container-open panics become typed errors. All explicit Cargo
  profiles keep `panic = "unwind"`.
- H-29: B-06 no longer burns its budget on ordinary images or accepts a
  near-footer splice. Contiguous gap-free carves are skipped unless they are
  truncated, contain filler, or are PDFs with multiple footers; skipped clusters
  are scored for filler/header evidence before deep validation; only
  `validity == verified` stitches are emitted. `--max-frag-candidates` is now
  the authoritative work-unit budget, while `--frag-time-limit` is a flagged
  wall-clock safety net. Both incomplete paths emit coded warnings and exit 3.
  The D1-style profile and strengthened X15 control are recorded in
  `bench/results/d1_fragment_profile.json` and `docs/VALIDATION.md`.
- H-11/H-22: hostile E01 chunk sizes are rejected with a typed error before
  allocation; stdin spooling accepts an explicit byte limit and spool directory;
  short final E01 chunks are read at their logical length; checksum/inflate
  failures are handled by the configured read-error policy instead of aborting
  unconditionally. Four `tests/regress_e01_safety.rs` tests cover the hostile
  header, the short final chunk, damaged-chunk reporting and the abort partial
  report.
- H-06: JPEG decode validation now checks the claimed SOF frame size against
  `--max-validator-memory` and an optimistic entropy capacity before invoking
  the decoder; oversized or implausible claims are `unverified`. Arithmetic
  frames are exempt from the entropy heuristic but not the memory budget.
- R-02: PNG decode validation now checks the expected filtered-scanline size
  at IHDR against the validator budget before inflating anything. Inflation
  streams IDAT chunks through a fixed 64 KiB buffer, checks filter bytes as
  rows arrive, handles Adam7 without a row-offset vector, and never retains
  the full compressed or decoded image. A PNG above the bound is downgraded to
  `validation=partial` rather than inflated. Four `tests/png_decode_budget.rs`
  tests cover extreme dimensions, an explicit budget, a 50,335,744-byte
  expansion under a peak-RSS assertion, and an invalid filter byte.

### Notes

- The frozen benchmark, lockbox results, published figures and protocol text
  are not modified or rebuilt by this work. The distribution binaries are
  rebuilt only in the final 0.0.3 release step from tag `v0.0.3`; see
  `dist/README.md`. B-06 remains opt-in; the D1-style development profile and
  X15 control are development evidence, not published benchmark recall claims.
- E01 segment discovery supports the usual two-digit base-36 suffixes (up to
  `.EZZ`, 1295 segments); sets with longer suffixes are rejected explicitly
  rather than partially discovered.
- H-14 fuzz smoke: the six new targets each ran 60 s locally (235,272
  executions total), with no crash, timeout, OOM or artifact. Real-tool E01
  and VMDK container seeds were SKIPPED because the acquisition tools are not
  installed; the historical seven-target run is not presented as a
  post-change result.
- H-15 X23 re-timing found no source-build slowdown (1 thread median 0.489 s,
  default 0.156 s); the historical 0.0.2 musl dist binary showed a 3.51x
  parallel slowdown (0.694 s versus 2.436 s). The final 0.0.3 musl release
  binary still showed X23 (default 2.80 s versus 1 thread 1.26 s) and R5
  (5.50 s against the <= 1.0 s target); both were recorded without allocator
  or timing changes. See `dist/README.md` and `docs/VALIDATION.md`.
- The 0.0.3 release binaries were rebuilt from local tag `v0.0.3`, executed,
  and checksummed; the Windows executable was run under Wine 10.0 on Linux,
  not on a Windows runner. Final-head CI run `45095456201` failed and logs
  were unavailable at the time of the 0.0.3 release note; later CI fixes
  (N-35..N-40/D-60..D-62) produced observed green run `45121233267` at
  `7b570bd` (27/27 jobs, archived). No Windows-runner execution claim is made.

## [0.0.2] — 2026-11-19

Reliability, forensic-reporting and test release. Carving behaviour for
JPEG/PNG/PDF is preserved on the published benchmark; report schema 2 is
additive and schema 1 remains available.

### Added

- Library crate `lazare` with a thin `src/main.rs`; all parsers, scanning and
  reporting are usable from Rust tests and fuzz targets.
- `ImageSource` abstraction (read-only, checked reads) with a raw-file
  implementation that falls back to seeking for block devices whose metadata
  size is zero.
- Format registry that drives `--types`, the `signatures` command, header
  search and output extensions.
- `--validate structure|decode`; per-file `validation`
  (`structure`/`decoded`/`partial`/`unverified`) and `validated_bytes`.
  Decode mode validates JPEG baseline MCU counts, PNG IDAT inflation and PDF
  xref targets.
- `--align none|auto|cluster|sector` (default `none` preserves history).
- `--max-truncated-size` (default 16 MiB) and `--max-memory`.
- Report schema 2: `schema_version`, `tool_info`, `input` (size/mtime/SHA-256
  before and after), `argv`, `options`, `case_id`, `examiner`, ISO-8601
  `started_at`, `warnings`, and per-file `lba`, `cluster`, `partition_index`,
  `extent_id`, `allocated`, `source`, `fragments`.
- `--report-schema 1` for legacy consumers, `--hash-image`, `--case-id`,
  `--examiner`, `--manifest` (SHA256SUMS for carved files).
- Multi-volume scanning (A-07): `--partition largest|all|N` (default `all`)
  plus gap scanning by default; `--include-gaps` stays accepted, and the new
  `--no-gaps` flag restores the historical skipped-gap behaviour.
  Multi-volume runs write each volume into its own `part1/`, `part2/`, …
  subdirectory.
- Coded warnings and completeness exit code (A-07): every volume, gap or
  partition that was not scanned is reported as a warning object
  `{code, message}` in the report and on stderr — `VOLUME_NOT_SCANNED`,
  `GAP_NOT_SCANNED`, `VOLUME_UNSUPPORTED`, `FS_DETECTION_FAILED`,
  `IMAGE_MODIFIED` — and makes the run exit **3** ("finished but incomplete").
  `RAW_SCANS_ALLOCATED` stays informational and does not change the exit code
  (behaviour change, see below).
- Report schema 2 adds `volumes[]` (every detected volume and whether it was
  scanned) and `regions[]` (`kind = free|allocated|gap|unsupported`, `offset`,
  `len`, `scanned`, `partition_index`), so a reader can see exactly which
  bytes were read.
- New documentation: `SECURITY.md`, `CONTRIBUTING.md`, `docs/ARCHITECTURE.md`;
  `docs/DECISIONS.md` (D-01…D-28) records every consequential decision, and
  `docs/VALIDATION.md` records the execution evidence.
- Rebuilt distribution binaries: `dist/lazare-linux-x86_64` (static-pie musl,
  stripped) and `dist/lazare-windows-x86_64.exe` (PE32+, stripped), both
  `lazare 0.0.2`, with `dist/SHA256SUMS` regenerated after the final internal
  `ScanInput` refactor. The Windows binary is built and format-checked but has
  not been executed on Windows.
- `docs/report.schema.json` plus a CLI test that checks the emitted key sets
  against the schema.
- Integration tests (`tests/fs_detect.rs`, `tests/scan_integration.rs`,
  `tests/cli_contract.rs`), property tests (`tests/properties.rs`) and thirteen
  cargo-fuzz targets: the seven original targets with seeds from the benchmark
  images plus six H-14 parser targets with deterministic evidence-format and
  hostile-input seeds.
- Hidden, bounded fixture builders shared by `tests/evidence_formats.rs`,
  `examples/gen_fuzz_seeds.rs`, the six new fuzz targets and five structured
  parser property tests. The CI fuzz matrix lists all thirteen targets.
- `.github/workflows/ci.yml` (3-OS fmt/clippy/test/doc/build, MSRV,
  cargo-deny/audit, benchmark smoke, conditional nightly fuzz matrix) with a
  pinned direct actionlint 1.7.12 install and lint step.
- `bench/run_benchmark.py --smoke`: builds an 8 MiB synthetic FAT32 image
  without root/loop devices and runs Lazare unallocated + raw.
- `scripts/gate.sh`, `scripts/fuzz.sh`, `scripts/coverage.sh`,
  `scripts/lockbox_run.sh`, `scripts/benchmark_full.sh`, `deny.toml`,
  `docs/{PROGRESS,DECISIONS,DEPENDENCIES,BENCHMARK_PROTOCOL,
  REVIEW_RESPONSE,VALIDATION}.md`.
- Local supply-chain verification with `cargo-audit 0.23.0` and
  `cargo-deny 0.21.0`; `deny.toml` updated for the current `unmaintained`
  configuration field.

### Changed

- MSRV raised to **1.85** to match the locked dependency set; the CI workflow
  is configured to check it.
- Release profile uses `panic = "unwind"` and `overflow-checks = true`.
  Filesystem detection is wrapped in `catch_unwind`; auto mode falls back to a
  raw scan with a warning (exit 3) instead of aborting.
- PDF document boundaries: a `%PDF-` header starts a new document only when it
  follows `%%EOF`; headers inside uncompressed streams/attachments stay part
  of the outer document.
- PDF completion read-ahead: an early `%%EOF` requests more data when the rest
  of the current window is whitespace or looks like a new revision, so
  linearized and incremental-update PDFs are carved whole without swallowing
  NUL padding.
- PNG salvage: a complete IHDR+IDAT followed by an invalid chunk type yields a
  truncated prefix instead of rejecting the whole candidate.
- Baseline JPEG validation uses a strict Huffman/MCU count; spliced files are
  reported `validation=partial`.
- Zero-tail trimming preserves payload bytes and enforces a 16-byte floor;
  truncated files are capped by `--max-truncated-size`.
- Nested candidates are resolved in memory before writing; output ordering and
  naming are deterministic across thread counts and chunk sizes.
- FAT32/NTFS `cluster` is the real on-disk cluster number (FAT32 starts at 2);
  `FsInfo.data_start` records the first data cluster.
- `status=complete` is documented as structural completeness, not “the file
  opens”.
- **Behaviour change:** `lazare scan --mode raw` no longer exits 3 because of
  the informational `RAW_SCANS_ALLOCATED` warning (raw mode reads everything,
  so no evidence is omitted). Runs that genuinely omit volumes/gaps still exit
  3 via the new coded warnings above.
- **Behaviour change (A-07 step 2, user-approved):** the default scan now
  reads the free space of **all** supported volumes plus all gaps and
  unsupported partitions. A default run of an MBR image therefore carves more
  files and exits 0 instead of 3. Pass `--partition largest --no-gaps` to
  restore the v0.0.1/step-1 view; coded warnings and exit 3 still apply to any
  run that actually leaves evidence unscanned.
- **Behaviour change:** the benchmark runner pins `--partition largest
  --no-gaps` for Lazare so the published v0.0.1 search space and results remain
  reproducible; exit codes 0 and 3 are both accepted.
- Documentation is now English-only across README, release docs, `docs/`,
  source comments and reports; the technical report is now `docs/REPORT.md`.

### Fixed

- F-01: early `%%EOF` in a PDF no longer truncates linearized/incremental
  documents (R1).
- F-02: embedded `%PDF-` no longer cuts the outer PDF (R2/R3).
- F-03: corrupt MFT/attributes return errors instead of panicking; auto mode
  falls back to raw with exit 3 (R7).
- F-04: spliced JPEGs are detected under `--validate decode` (R4c).
- F-05: truncated JPEG/PNG heads are salvaged (R4a/R4b) where structurally
  possible.
- F-06: 25,811 fake headers in 64 MiB scan in under one second (R5).
- F-07: zero-tail candidates no longer produce 64 MiB truncated files (R6).
- F-13: reports carry run parameters, source hash, tool version, LBA/cluster
  and ISO timestamps.
- F-14: pipeline split into small functions; no `too_many_arguments` allows;
  no write-then-delete for nested files.
- Parser hardening: `fs/*` and `signatures/*` deny `indexing_slicing`,
  `unwrap_used`, `expect_used`; `#![forbid(unsafe_code)]` crate-wide.
- NTFS volume size off-by-one: the boot-sector field at offset 0x28 stores
  *(sectors − 1)* because the backup boot sector lives in the last sector.
  The parser now adds 1 (clamped to the partition size), so `regions[]` tile
  the image exactly and `$Bitmap` is not larger than the computed cluster
  count. Unit test
  `volume_sector_count_includes_the_backup_boot_sector` locks it in.

### Removed

- `panic = "abort"` from the release profile.
- `ScanStats.trimmed_tail` (never incremented; not part of any published
  schema).
- All `#[allow(clippy::too_many_arguments)]`.

### Compatibility

- CLI subcommands, flags, output naming, JSON/CSV field names and meanings of
  existing fields are unchanged. New fields are additive.
- Report schema 1 can be emitted with `--report-schema 1`.
- Historical defaults remain: `--align none`, `--validate structure`,
  `--max-truncated-size 16M`.
- Published benchmark numbers remain those of 0.0.1; the 0.0.2 carve results
  were verified byte-for-byte identical on all four benchmark images.

### Validation

All execution evidence is collected in `docs/VALIDATION.md`; published figures
remain those of 0.0.1.

- `scripts/gate.sh` finished **GATE GREEN**: 62 tests, 10/10 repro PASS, smoke
  TP=3/FP=0 unallocated and TP=3/FP=1 raw, plus fmt/clippy/doc/MSRV/release,
  actionlint, cargo-deny and cargo-audit.
- `scripts/fuzz.sh 60` ran 7 targets × 60 s: 18,520,025 executions, no crash,
  timeout, OOM or artifact.
- `scripts/coverage.sh 60` measured 2859/4508 covered lines = **63.42%**; the
  CI/local floor is honestly 60%, not 80%.
- GitHub Actions run `44548142275` on `3b6eb01` succeeded with all jobs green;
  the push-event fuzz matrix was skipped by its schedule/workflow_dispatch
  trigger.
- The 20-seed lockbox was executed exactly once into `bench/results/lockbox-v1`
  with dataset and result checksums verified; results were not used for tuning.
- The full 4-image/3-repetition benchmark was re-run into
  `bench/results/full-0.0.2` with checksums verified. All 20 rows are
  metric-identical to the frozen 0.0.1 `bench/results/final/results.json`.

### Known gaps

See `docs/REVIEW_RESPONSE.md` for the status of every guide ID (A-01…D-03).
Scientific benchmark items C-02 and C-09 are open and C-06/C-07 are partial;
lockbox-v1 covers only the D1-style profile and D2–D7 remain OPEN. The packaged
Windows binary, the `viewable` PDF check (`qpdf`/`pdftoppm` unavailable),
same-search-space baselines, ablations, block-level metrics and advanced
statistics are not claimed. Fuzz, coverage, cargo-deny/audit and GitHub CI were
executed as recorded in `docs/VALIDATION.md`; no claim is made beyond that
evidence.

## [0.0.1] — 2026-11-17

Initial release.

### Added

- Header/footer carving for JPEG, PNG and PDF from raw images.
- FAT32 and NTFS detection, unallocated extents, cluster-aware accounting.
- Parallel scanning, structural scoring, truncation repair, nested
  suppression, JSON/CSV reports and documentation.
- 30-file synthetic corpus, four 64 MiB benchmark images, comparison against
  Foremost, Scalpel and PhotoRec, and a CFReDS RM#2 run.

[0.0.2]: https://example.invalid/lazare/compare/v0.0.1...v0.0.2
[0.0.1]: https://example.invalid/lazare/releases/tag/v0.0.1
