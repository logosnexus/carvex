#![deny(clippy::indexing_slicing, clippy::unwrap_used, clippy::expect_used)]

mod image_cmd;

use crate::fs::{self, FsInfo, HistorySources, PartitionSel};
use crate::imaging;
use crate::io::{
    open_image_with_options, sha256_source, ContainerLimits, FreeStreamSource, InputFormat,
    OnReadError, OpenOptions, OpenedImage, RegionLog, UnreadableRegion, VhdSectorBitmap,
    DEFAULT_MAX_CONTAINER_SECTIONS,
};
use crate::report;
use crate::scan::{
    self, AlignMode, Fragment, MetadataPassStats, MetadataResult, ScanContext, ScanMode,
    ScanOptions, ScanReport, SyncMode, VolumeSummary, Warning, DEFAULT_FRAG_TIME_LIMIT_MS,
    DEFAULT_MAX_FRAGMENTS, DEFAULT_MAX_FRAG_CANDIDATES, DEFAULT_MAX_GAP_CLUSTERS,
    DEFAULT_MAX_REGIONS, DEFAULT_MAX_WORK_PER_CANDIDATE, SCHEMA_VERSION,
};
use crate::signatures::{FileType, PdfEofMode, ValidationMode, DEFAULT_MAX_VALIDATOR_MEMORY};
use crate::ui;
use crate::util::{human_size, parse_size, Extent};
use anyhow::{bail, Context, Result};
use clap::builder::styling::{AnsiColor, Effects, Styles};
use clap::{Args, CommandFactory, FromArgMatches, Parser, Subcommand};
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// `--partition largest|all|<N>` (A-07).
fn parse_partition_sel(s: &str) -> Result<PartitionSel, String> {
    s.parse()
}

#[derive(Parser)]
#[command(
    name = "lazare",
    version,
    about = "Multi-format header/footer file carver for JPEG, PNG, PDF, DOCX, XLSX, PPTX, SQLite, MP4, ZIP and RAR with FAT, exFAT and NTFS awareness",
    long_about = "Lazare recovers deleted JPEG, PNG, PDF, Word DOCX, Excel XLSX,\n\
PowerPoint PPTX, SQLite, MP4, ZIP and RAR files from raw disk images. All\n\
supported signatures are scanned by default; --types narrows the set. It\n\
combines signature carving (header/footer) with structural validation and,\n\
for FAT12/16/32, exFAT and NTFS, restricts scanning to unallocated clusters\n\
reported by the filesystem allocation metadata (FAT, exFAT bitmap or $Bitmap).",
    override_usage = "lazare [OPTIONS] <COMMAND>",
    styles = HELP_STYLES,
    disable_help_flag = true,
    disable_version_flag = true,
    after_help = "Examples:\n  \
lazare info disk.img\n  \
lazare scan disk.img -o recovered\n  \
lazare scan disk.img -o recovered --mode unallocated --repair --json-report report.json\n  \
lazare scan disk.img -o out --partition 1 -vv --log-file run.log\n\n\
Run 'lazare scan --help' for every option, grouped by Input, Detection, Output, Display and Misc.\n\
Always work on a forensic copy; Lazare opens the image read-only."
)]
struct Cli {
    #[command(flatten)]
    display: DisplayArgs,
    #[command(flatten)]
    general: GeneralArgs,
    #[command(subcommand)]
    command: Command,
}

/// `-h` and `-V`, declared here so they sit under "Misc" with the other
/// general flags instead of alone under clap's default "Options".
#[derive(Args)]
struct GeneralArgs {
    /// Print help (see more with '--help')
    #[arg(short = 'h', long = "help", action = clap::ArgAction::Help, global = true, help_heading = "Misc", display_order = 590)]
    help: Option<bool>,
    /// Print version
    #[arg(short = 'V', long = "version", action = clap::ArgAction::Version, help_heading = "Misc", display_order = 580)]
    version: Option<bool>,
}

/// Colours for `--help` (clap prints help before the UI is initialised).
const HELP_STYLES: Styles = Styles::styled()
    .header(AnsiColor::Yellow.on_default().effects(Effects::BOLD))
    .usage(AnsiColor::Yellow.on_default().effects(Effects::BOLD))
    .literal(AnsiColor::Green.on_default().effects(Effects::BOLD))
    .placeholder(AnsiColor::Cyan.on_default());

/// Display options that apply to every command.
#[derive(Args)]
struct DisplayArgs {
    /// When to use colour: auto, always or never (`NO_COLOR` is honoured)
    #[arg(long, value_enum, default_value_t = ui::ColorMode::Auto, global = true, help_heading = "Display", display_order = 400)]
    color: ui::ColorMode,
    /// Never use colour (same as --color never)
    #[arg(long, global = true, help_heading = "Display", display_order = 410)]
    no_color: bool,
    /// Show full error chains and backtraces (implies -vv)
    #[arg(long, global = true, help_heading = "Display", display_order = 440)]
    debug: bool,
}

#[derive(Subcommand)]
// A boxed ScanArgs would only move the cost around; the enum lives on the
// stack for one parse.
#[allow(clippy::large_enum_variant)]
enum Command {
    /// Identify the filesystem and print volume/allocation statistics
    Info(InfoArgs),
    /// Scan an image and write carved files plus a report
    Scan(ScanArgs),
    /// Copy a source to one raw image and list what could not be read
    Image(image_cmd::ImageArgs),
    /// Show built-in signatures and validators
    #[command(disable_help_flag = true)]
    Signatures,
}

#[derive(Parser)]
#[command(
    override_usage = "lazare info <IMAGE> [OPTIONS]",
    disable_help_flag = true
)]
struct InfoArgs {
    /// Disk image or volume image (`-` reads stdin)
    #[arg(help_heading = "Input", display_order = 100)]
    image: PathBuf,
    /// Image container: auto, raw, split, e01, vhd, vmdk or stdin
    #[arg(help_heading = "Input", display_order = 110, long, value_enum, default_value_t = InputFormat::Auto)]
    input_format: InputFormat,
    /// Allow VMDK extents outside the descriptor directory (unsafe)
    #[arg(help_heading = "Input", display_order = 120, long)]
    allow_external_extents: bool,
    /// What to do when a byte range cannot be read (default: zero-fill)
    #[arg(help_heading = "Input", display_order = 130, long, value_enum, default_value_t = OnReadError::ZeroFill)]
    on_read_error: OnReadError,
    /// Maximum bytes spooled from stdin (0 = unlimited)
    #[arg(help_heading = "Input", display_order = 140, long, value_parser = parse_size, default_value = "0")]
    max_stdin_bytes: u64,
    /// Dynamic VHD sector bitmap: ignore (default) or honour (§9 Q15)
    #[arg(
        help_heading = "Input",
        display_order = 150,
        long,
        value_enum,
        default_value = "ignore"
    )]
    vhd_sector_bitmap: VhdSectorBitmap,
    /// Directory for the stdin spool file
    #[arg(help_heading = "Input", display_order = 160, long)]
    spool_dir: Option<PathBuf>,
    /// Maximum container metadata memory (default: 1G)
    #[arg(help_heading = "Input", display_order = 190, long, value_parser = parse_size, default_value = "1G")]
    max_memory: u64,
    /// Maximum sections in one container segment (0 = unlimited)
    #[arg(help_heading = "Input", display_order = 200, long, default_value_t = DEFAULT_MAX_CONTAINER_SECTIONS)]
    max_container_sections: usize,
    /// Select a 1-based MBR slot / GPT partition number
    #[arg(
        help_heading = "Input",
        display_order = 170,
        long,
        conflicts_with = "offset"
    )]
    partition: Option<usize>,
    /// Force the volume boot-sector offset (bytes, suffix K/M/G allowed)
    #[arg(help_heading = "Input", display_order = 180, long, value_parser = parse_size, conflicts_with = "partition")]
    offset: Option<u64>,
    /// Print machine-readable JSON
    #[arg(help_heading = "Output", display_order = 300, long)]
    json: bool,
    /// Do not print the logo, tagline and disclaimer
    #[arg(help_heading = "Display", display_order = 450, long)]
    no_banner: bool,
}

#[derive(Parser)]
#[command(
    override_usage = "lazare scan <IMAGE> -o <DIR> [OPTIONS]",
    disable_help_flag = true,
    after_help = "NOTE: PDF '--validate decode' verifies the object graph, xref and page \
tree; page content is not rendered. Its validity_reason is decoded_object_graph.\n\n\
Examples:\n  \
lazare scan disk.img -o recovered\n  \
lazare scan disk.img -o recovered --mode unallocated --repair --json-report report.json\n  \
lazare scan evidence.E01 -o recovered --types jpg,pdf --min-size 4K --log-file run.log\n  \
lazare scan disk.img -o recovered --json -q > findings.ndjson"
)]
struct ScanArgs {
    /// Disk image or volume image (`-` reads stdin; never modified)
    #[arg(help_heading = "Input", display_order = 100)]
    image: PathBuf,
    /// Image container: auto, raw, split, e01, vhd, vmdk or stdin
    #[arg(help_heading = "Input", display_order = 110, long, value_enum, default_value_t = InputFormat::Auto)]
    input_format: InputFormat,
    /// Allow VMDK extents outside the descriptor directory (unsafe)
    #[arg(help_heading = "Input", display_order = 120, long)]
    allow_external_extents: bool,
    /// What to do when a byte range cannot be read (default: zero-fill)
    #[arg(help_heading = "Input", display_order = 130, long, value_enum, default_value_t = OnReadError::ZeroFill)]
    on_read_error: OnReadError,
    /// Maximum bytes spooled from stdin (0 = unlimited)
    #[arg(help_heading = "Input", display_order = 140, long, value_parser = parse_size, default_value = "0")]
    max_stdin_bytes: u64,
    /// Dynamic VHD sector bitmap: ignore (default) or honour (§9 Q15)
    #[arg(
        help_heading = "Input",
        display_order = 150,
        long,
        value_enum,
        default_value = "ignore"
    )]
    vhd_sector_bitmap: VhdSectorBitmap,
    /// Directory for the stdin spool file
    #[arg(help_heading = "Input", display_order = 160, long)]
    spool_dir: Option<PathBuf>,
    /// Comma-separated types: jpeg,jpg,png,pdf,docx,xlsx,pptx,sqlite,mp4,zip,rar (default: all)
    #[arg(
        help_heading = "Detection",
        display_order = 200,
        short = 't',
        long = "types",
        value_delimiter = ',',
        default_value = "jpeg,png,pdf,docx,xlsx,sqlite,pptx,mp4,zip,rar"
    )]
    types: Vec<FileType>,
    /// Output directory for carved files (must be empty unless --force)
    #[arg(help_heading = "Output", display_order = 300, short, long)]
    output: PathBuf,
    /// Space to scan: auto, unallocated, raw, allocated
    #[arg(help_heading = "Input", display_order = 170, long, value_enum, default_value_t = ScanMode::Auto)]
    mode: ScanMode,
    /// Minimum carved file size (bytes, suffix K/M/G allowed)
    #[arg(help_heading = "Detection", display_order = 220, long, value_parser = parse_size, default_value = "256")]
    min_size: u64,
    /// Maximum bytes to inspect after a header before giving up
    #[arg(help_heading = "Detection", display_order = 230, long, value_parser = parse_size, default_value = "64M")]
    max_size: u64,
    /// Maximum size of a truncated file written without --repair (0 = unlimited)
    #[arg(help_heading = "Detection", display_order = 250, long, value_parser = parse_size, default_value = "16M")]
    max_truncated_size: u64,
    /// Print only findings, warnings and errors
    #[arg(
        help_heading = "Display",
        display_order = 420,
        short = 'q',
        long,
        conflicts_with = "verbose"
    )]
    quiet: bool,
    /// More detail: -v lists rejected candidates, -vv adds offsets and signature matches
    #[arg(help_heading = "Display", display_order = 430, short = 'v', long, action = clap::ArgAction::Count)]
    verbose: u8,
    /// Do not print the logo, tagline and disclaimer
    #[arg(help_heading = "Display", display_order = 450, long)]
    no_banner: bool,
    /// Print one JSON object per finding on stdout (NDJSON); the display stays on stderr
    #[arg(help_heading = "Display", display_order = 460, long)]
    json: bool,
    /// Append a plain-text copy of the run (no colour) to this file
    #[arg(
        help_heading = "Display",
        display_order = 470,
        long,
        value_name = "PATH"
    )]
    log_file: Option<PathBuf>,
    /// Maximum concurrent working memory for carve, join and write buffers;
    /// carved output is streamed from the source, not retained in RAM. The
    /// E01 chunk table (checked against this value when the image opens) and
    /// per-thread inflate buffers are not part of that pool: it is not a
    /// total-RSS cap.
    #[arg(help_heading = "Misc", display_order = 530, long, value_parser = parse_size, default_value = "1G")]
    max_memory: u64,
    /// Maximum sections in one container segment (0 = unlimited)
    #[arg(help_heading = "Misc", display_order = 570, long, default_value_t = DEFAULT_MAX_CONTAINER_SECTIONS)]
    max_container_sections: usize,
    /// Maximum working memory for one decode validator (0 = default)
    #[arg(help_heading = "Misc", display_order = 560, long, visible_alias = "max-decode-bytes", value_parser = parse_size, default_value_t = DEFAULT_MAX_VALIDATOR_MEMORY)]
    max_validator_memory: u64,
    /// Deterministic limit on header candidates evaluated (0 = default limit)
    #[arg(help_heading = "Misc", display_order = 540, long, value_parser = clap::value_parser!(u64), default_value_t = scan::DEFAULT_MAX_CANDIDATES)]
    max_candidates: u64,
    /// Deterministic analyzer + validator byte budget for one candidate (0 = unlimited)
    #[arg(help_heading = "Misc", display_order = 550, long, value_parser = parse_size, default_value_t = DEFAULT_MAX_WORK_PER_CANDIDATE)]
    max_work_per_candidate: u64,
    /// Cap on bytes written by one scan (0 = unlimited)
    #[arg(help_heading = "Output", display_order = 360, long, value_parser = parse_size, default_value = "4G")]
    max_output: u64,
    /// Overall scan wall-clock budget in seconds (0 = unlimited); stops with a partial report
    #[arg(help_heading = "Misc", display_order = 520, long, value_parser = clap::value_parser!(u64), default_value_t = scan::DEFAULT_TIME_BUDGET_SECS)]
    time_budget: u64,
    /// Read chunk size for parallel scanning
    #[arg(help_heading = "Misc", display_order = 510, long, value_parser = parse_size, default_value = "4M")]
    chunk_size: u64,
    /// Worker threads (0 = number of CPUs)
    #[arg(help_heading = "Misc", display_order = 500, long, default_value_t = 0)]
    threads: usize,
    /// Minimum structural validation score (0-100)
    #[arg(
        help_heading = "Detection",
        display_order = 240,
        long,
        default_value_t = 50
    )]
    min_score: u8,
    /// Repair truncated files only with a deep proof (PDF: xref/trailer rebuild; DOCX/XLSX/PPTX/ZIP: central directory rebuilt from verified entries; PNG/JPEG: crop to recovered rows); progressive JPEG and interlaced PNG stay partial
    #[arg(help_heading = "Detection", display_order = 280, long)]
    repair: bool,
    /// With --repair, score a deep-validated repair on the repaired bytes for --min-score; this is the default (§9 Q13 / D-79)
    #[arg(
        help_heading = "Detection",
        display_order = 290,
        long,
        conflicts_with = "no_repair_rescore"
    )]
    repair_rescore: bool,
    /// With --repair, keep the carved-prefix score for --min-score (legacy pre-Q13 behavior)
    #[arg(
        help_heading = "Detection",
        display_order = 300,
        long,
        conflicts_with = "repair_rescore"
    )]
    no_repair_rescore: bool,
    /// Only write files whose footer was found, not verified (see validity)
    #[arg(help_heading = "Detection", display_order = 310, long)]
    complete_only: bool,
    /// Only write files whose authoritative validity is verified
    #[arg(help_heading = "Detection", display_order = 320, long)]
    verified_only: bool,
    /// PDF %%EOF selection strategy
    #[arg(help_heading = "Detection", display_order = 260, long, value_enum, default_value_t = PdfEofMode::Smart)]
    pdf_eof: PdfEofMode,
    /// Drop later files with an identical SHA-256; identical B-06 joins are
    /// always collapsed (L5)
    #[arg(help_heading = "Detection", display_order = 330, long)]
    dedupe_hashes: bool,
    /// Keep images/PDFs embedded inside a complete carved container
    #[arg(help_heading = "Detection", display_order = 340, long)]
    keep_nested: bool,
    /// Validate structure only, or also decode the payload
    #[arg(help_heading = "Detection", display_order = 210, long, value_enum, default_value_t = ValidationMode::Structure)]
    validate: ValidationMode,
    /// Candidate alignment: none (historical), auto, cluster, sector
    #[arg(help_heading = "Detection", display_order = 270, long, value_enum, default_value_t = AlignMode::None)]
    align: AlignMode,
    /// Output durability: each (flush every file), batch, or none
    #[arg(help_heading = "Output", display_order = 370, long, value_enum, default_value_t = SyncMode::Batch)]
    sync: SyncMode,
    /// Allow writing into a non-empty output directory
    #[arg(help_heading = "Output", display_order = 310, long)]
    force: bool,
    /// Write SHA256SUMS for the carved files
    #[arg(help_heading = "Output", display_order = 320, long)]
    manifest: bool,
    /// Select partitions: 'all' (default), 'largest' (historical) or a 1-based number
    #[arg(help_heading = "Input", display_order = 180, long, value_parser = parse_partition_sel, conflicts_with = "offset")]
    partition: Option<PartitionSel>,
    /// Scan image regions outside every supported volume (gaps and
    /// partitions without a supported filesystem); on by default
    #[arg(
        help_heading = "Input",
        display_order = 200,
        long,
        conflicts_with = "no_gaps"
    )]
    include_gaps: bool,
    /// Restore the historical behaviour: do not scan gaps or unsupported
    /// partitions (use with `--partition largest`)
    #[arg(
        help_heading = "Input",
        display_order = 210,
        long,
        conflicts_with = "include_gaps"
    )]
    no_gaps: bool,
    /// Maximum detailed `regions[]` rows before adjacent rows of the same
    /// scanned state are summarised (0 = unlimited; H-27)
    #[arg(help_heading = "Output", display_order = 380, long, value_parser = clap::value_parser!(u64), default_value_t = DEFAULT_MAX_REGIONS)]
    max_regions: u64,
    /// Opt in to bounded B-06 gap carving (filler/header gaps; PNG chunk-CRC gaps)
    /// Filler is zero/low-cardinality (<=8 distinct bytes) or a repeated period <=32.
    /// Every type is joined; MP4 joins are structural, the others verified.
    /// PNG chunk-CRC gaps require both --fragment-recovery and --validate decode;
    /// with --fragment-recovery alone those gaps are not joined. A unique CRC match
    /// is still checked by deep decode validation; ambiguous joins are suspect.
    #[arg(help_heading = "Detection", display_order = 350, long)]
    fragment_recovery: bool,
    /// Maximum gap between joined fragments, in clusters (B-06)
    #[arg(
        help_heading = "Detection", display_order = 360,
        long,
        value_parser = clap::value_parser!(u64).range(1..=1_000_000),
        default_value_t = DEFAULT_MAX_GAP_CLUSTERS
    )]
    max_gap: u64,
    /// Maximum candidate joins evaluated by B-06
    #[arg(
        help_heading = "Detection", display_order = 370,
        long,
        value_parser = clap::value_parser!(u64).range(1..=1_000_000),
        default_value_t = DEFAULT_MAX_FRAG_CANDIDATES as u64
    )]
    max_frag_candidates: u64,
    /// Wall-clock budget for B-06, in milliseconds
    #[arg(
        help_heading = "Detection", display_order = 380,
        long,
        value_parser = clap::value_parser!(u64).range(1..=600_000),
        default_value_t = DEFAULT_FRAG_TIME_LIMIT_MS
    )]
    frag_time_limit: u64,
    /// Join a PNG of up to this many fragments, closing each break with the
    /// chunk CRC-32 (experimental; needs --fragment-recovery and --validate
    /// decode; 2 keeps B-06 as it was)
    #[arg(
        help_heading = "Detection", display_order = 385,
        long,
        value_parser = clap::value_parser!(u64).range(2..=8),
        default_value_t = DEFAULT_MAX_FRAGMENTS as u64
    )]
    max_fragments: u64,
    /// Experimental (D-155): reassemble JPEG and PNG files in any number of
    /// fragments by how well each cluster continues the image; JPEG results
    /// are always suspect, PNG results are kept only when every chunk CRC
    /// matches (needs --fragment-recovery)
    #[arg(help_heading = "Detection", display_order = 386, long)]
    image_reassembly: bool,
    /// H-27: add a second pass over one volume's free-space stream (concatenated free extents).
    /// Only ascending-LBA fragments are recovered; allocated clusters are never read. Requires
    /// exactly one selected volume and filesystem detection.
    #[arg(help_heading = "Detection", display_order = 390, long)]
    free_stream: bool,
    /// H-28/H-29: recover deleted FAT, exFAT and NTFS directory entries and MFT records.
    /// Requires filesystem detection and at least one selected volume.
    #[arg(help_heading = "Detection", display_order = 400, long)]
    metadata: bool,
    /// D-153: with --metadata on NTFS, also look for deleted files whose MFT record was
    /// reused: record images in `$LogFile`, the `$MFT` of Volume Shadow Copy snapshots, and
    /// deletions named in `$UsnJrnl`. Comma-separated: logfile, usn, vss or all.
    #[arg(
        help_heading = "Detection",
        display_order = 401,
        long,
        value_enum,
        value_delimiter = ',',
        value_name = "SOURCES",
        requires = "metadata"
    )]
    metadata_history: Vec<HistoryArg>,
    /// D-156 (experimental): reassemble MP4, ZIP/DOCX/XLSX/PPTX and SQLite files
    /// split into any number of pieces by following the file's own index (MP4
    /// sample table, ZIP central directory, SQLite b-tree pages) through the
    /// volume's free space. Needs filesystem detection. MP4 results are
    /// structural; a result more than one placement explains is suspect.
    #[arg(help_heading = "Detection", display_order = 410, long)]
    index_reassembly: bool,
    /// Force the volume boot-sector offset (bytes, suffix K/M/G allowed)
    #[arg(help_heading = "Input", display_order = 190, long, value_parser = parse_size, conflicts_with = "partition")]
    offset: Option<u64>,
    /// Skip filesystem detection (raw scanning only)
    #[arg(help_heading = "Input", display_order = 220, long)]
    no_fs: bool,
    /// Hash the complete source image (streaming, can be slow)
    #[arg(help_heading = "Input", display_order = 230, long)]
    hash_image: bool,
    /// Save the header candidates found by discovery so a later run can skip it
    #[arg(
        help_heading = "Input",
        display_order = 235,
        long,
        value_name = "FILE",
        conflicts_with = "resume"
    )]
    save_session: Option<PathBuf>,
    /// Skip discovery and carve the candidates saved by --save-session
    #[arg(help_heading = "Input", display_order = 236, long, value_name = "FILE")]
    resume: Option<PathBuf>,
    /// Case identifier stored in the report
    #[arg(help_heading = "Output", display_order = 390, long)]
    case_id: Option<String>,
    /// Examiner name stored in the report
    #[arg(help_heading = "Output", display_order = 400, long)]
    examiner: Option<String>,
    /// Write a machine-readable JSON report (schema 1 or 2)
    #[arg(help_heading = "Output", display_order = 330, long)]
    json_report: Option<PathBuf>,
    /// Write a CSV report
    #[arg(help_heading = "Output", display_order = 340, long)]
    csv_report: Option<PathBuf>,
    /// Write a self-contained HTML report with previews, grouped by camera and
    /// date
    #[arg(help_heading = "Output", display_order = 345, long)]
    html_report: Option<PathBuf>,
    /// JSON report schema: 2 (current) or 1 (legacy shape)
    #[arg(help_heading = "Output", display_order = 350, long, default_value_t = SCHEMA_VERSION, value_parser = clap::value_parser!(u8).range(1..=2))]
    report_schema: u8,
}

/// Run the CLI and return the process exit code.
///
/// 0 = success, 1 = runtime error (returned as `Err` by `main`),
/// 2 = clap usage error, 3 = finished but incomplete (warnings that mean
/// evidence was skipped, see `Warning::incomplete`).
pub fn run() -> Result<i32> {
    let cli = parse_cli();
    // D-135 (review bug 2): the log file is opened (in append mode) by
    // `ui::init`, so the path check has to come first.  The backing files of
    // split and container images are checked again once the image is open.
    if let Command::Scan(args) = &cli.command {
        if args.image != Path::new("-") {
            refuse_scan_outputs_over(args, std::slice::from_ref(&args.image))?;
        }
    }
    ui::init(ui_config(&cli))?;
    match cli.command {
        Command::Info(args) => info(args),
        Command::Scan(args) => scan(args),
        Command::Image(args) => image_cmd::image(args),
        Command::Signatures => {
            crate::signatures::print_signatures();
            Ok(0)
        }
    }
}

/// `--color` / `--no-color` as clap should see them. clap prints help and usage
/// errors before the UI exists, so it needs the choice from the raw arguments.
fn clap_color_choice(args: &[std::ffi::OsString]) -> clap::ColorChoice {
    let mut choice = clap::ColorChoice::Auto;
    let mut no_color = false;
    let mut iter = args.iter().skip(1).map(|arg| arg.to_string_lossy());
    while let Some(arg) = iter.next() {
        let value = match arg.as_ref() {
            "--" => break,
            "--no-color" => {
                no_color = true;
                continue;
            }
            "--color" => iter.next().map(std::borrow::Cow::into_owned),
            other => other.strip_prefix("--color=").map(str::to_string),
        };
        match value.as_deref() {
            Some("always") => choice = clap::ColorChoice::Always,
            Some("never") => choice = clap::ColorChoice::Never,
            Some("auto") => choice = clap::ColorChoice::Auto,
            _ => {}
        }
    }
    if no_color {
        clap::ColorChoice::Never
    } else {
        choice
    }
}

/// Parse the command line like `Cli::parse`, with help and usage errors
/// coloured according to `--color` / `--no-color`.
fn parse_cli() -> Cli {
    let args: Vec<std::ffi::OsString> = std::env::args_os().collect();
    let command = Cli::command().color(clap_color_choice(&args));
    let matches = command.get_matches_from(&args);
    Cli::from_arg_matches(&matches).unwrap_or_else(|err| err.exit())
}

/// Display settings for this run: the global options plus, for `scan`, the
/// verbosity, banner, JSON and log-file options, and for `info` and `image`
/// the banner option (D-138).
fn ui_config(cli: &Cli) -> ui::Config {
    let mut config = ui::Config {
        color: cli.display.color,
        no_color: cli.display.no_color,
        no_banner: true,
        debug: cli.display.debug,
        verbosity: ui::Verbosity::from_flags(false, 0, cli.display.debug),
        ..ui::Config::default()
    };
    if let Command::Scan(args) = &cli.command {
        config.no_banner = args.no_banner;
        config.json = args.json;
        config.log_file = args.log_file.clone();
        config.verbosity = ui::Verbosity::from_flags(args.quiet, args.verbose, cli.display.debug);
    }
    match &cli.command {
        Command::Info(args) => config.no_banner = args.no_banner,
        Command::Image(args) => config.no_banner = args.no_banner,
        Command::Scan(_) | Command::Signatures => {}
    }
    config
}

/// Default scan accounting used by `info`: all volumes and gaps are scanned
/// (A-07 step 2), free space only inside the supported volumes.
fn default_scan_flags() -> (bool, bool, bool, bool) {
    // (whole_image_scanned, scans_free, scans_allocated, include_gaps)
    (false, true, false, true)
}

fn print_info(
    args: &InfoArgs,
    image_len: u64,
    primary: &FsInfo,
    volumes: Vec<VolumeSummary>,
    regions: Vec<crate::fs::Region>,
) -> Result<i32> {
    if args.json {
        #[derive(Serialize)]
        struct Doc<'a> {
            schema_version: u8,
            image: String,
            image_size: u64,
            filesystem: &'a FsInfo,
            volumes: &'a [VolumeSummary],
            regions: &'a [crate::fs::Region],
        }
        let doc = Doc {
            schema_version: SCHEMA_VERSION,
            image: args.image.display().to_string(),
            image_size: image_len,
            filesystem: primary,
            volumes: &volumes,
            regions: &regions,
        };
        ui::out_line(format_args!("{}", serde_json::to_string_pretty(&doc)?));
        return Ok(0);
    }

    fs::print_info(&args.image, primary);
    ui::out_line(format_args!(""));
    ui::out_line(format_args!(
        "Unallocated space available for carving: {} ({} clusters)",
        human_size(primary.free_bytes()),
        primary.free_clusters
    ));
    if volumes.len() > 1 || !regions.is_empty() {
        ui::out_line(format_args!(""));
        ui::out_line(format_args!(
            "Volumes detected : {} (default scan selects all volumes and gaps)",
            volumes.len()
        ));
        for v in &volumes {
            ui::out_line(format_args!(
                "  [{}] {} at byte {} ({}), default scan: {}",
                v.index,
                v.fs,
                v.offset,
                human_size(v.length),
                if v.scanned { "yes" } else { "NO" }
            ));
        }
        ui::out_line(format_args!("Regions:"));
        for r in &regions {
            ui::out_line(format_args!(
                "  {:<11} offset={:<12} len={:<12} scanned={}",
                r.kind.to_string(),
                r.offset,
                format!("{} ({})", r.len, human_size(r.len)),
                if r.scanned { "yes" } else { "no" }
            ));
        }
    }
    Ok(0)
}

fn info(args: InfoArgs) -> Result<i32> {
    ui::banner();
    let options = OpenOptions {
        allow_external_extents: args.allow_external_extents,
        on_read_error: args.on_read_error,
        max_stdin_bytes: args.max_stdin_bytes,
        spool_dir: args.spool_dir.clone(),
        vhd_sector_bitmap: args.vhd_sector_bitmap,
        container: ContainerLimits {
            max_sections: args.max_container_sections,
            max_bytes: args.max_memory,
            stop: None,
        },
    };
    let image = open_image_with_options(&args.image, args.input_format, &options)?;
    for notice in &image.warnings {
        ui::warn(format_args!("warning[{}]: {}", notice.code, notice.message));
    }
    let len = image.len;
    let source = image.source.as_ref();

    // A forced offset or an explicit `--partition` is a single-volume view:
    // the user opted out of region accounting (same rule as `scan --offset`).
    if args.offset.is_some() || args.partition.is_some() {
        let fs = fs::detect_guarded(source, len, args.offset, args.partition)?;
        let volumes = vec![VolumeSummary::from_fs(1, &fs, true)];
        return print_info(&args, len, &fs, volumes, Vec::new());
    }

    let set = fs::detect_all_guarded(source, len)?;
    let largest = fs::select_volumes(&set, PartitionSel::Largest)?;
    let selected = fs::select_volumes(&set, PartitionSel::All)?;
    // Keep the largest volume as the `filesystem` summary; `volumes[]` and
    // `regions[]` describe the new all-volumes-plus-gaps default.
    let primary = largest
        .first()
        .or_else(|| selected.first())
        .context("no supported filesystem (FAT12/16/32, exFAT or NTFS) found")?;
    let volumes: Vec<VolumeSummary> = set
        .volumes
        .iter()
        .enumerate()
        .map(|(i, v)| {
            let chosen = selected
                .iter()
                .any(|s| s.offset == v.offset && s.length == v.length);
            VolumeSummary::from_fs(i + 1, v, chosen)
        })
        .collect();
    let (whole, free, alloc, gaps) = default_scan_flags();
    let regions = set.regions(&selected, whole, free, alloc, gaps);
    print_info(&args, len, primary, volumes, regions)
}

fn announce_fs(f: &FsInfo) {
    ui::info(format_args!(
        "Filesystem: {} at offset {}, {} free ({:.1}% in {} extent(s))",
        f.kind,
        f.offset,
        human_size(f.free_bytes()),
        if f.total_clusters == 0 {
            0.0
        } else {
            f.free_clusters as f64 * 100.0 / f.total_clusters as f64
        },
        f.free_extents.len()
    ));
}

/// Every file a scan writes besides the output directory, with the option
/// that names it, plus `--resume` (an input that no report may replace).
fn scan_file_paths(args: &ScanArgs) -> Vec<(&'static str, &Path)> {
    [
        ("--save-session", args.save_session.as_deref()),
        ("--resume", args.resume.as_deref()),
        ("--json-report", args.json_report.as_deref()),
        ("--csv-report", args.csv_report.as_deref()),
        ("--html-report", args.html_report.as_deref()),
        ("--log-file", args.log_file.as_deref()),
    ]
    .into_iter()
    .filter_map(|(flag, path)| path.map(|p| (flag, p)))
    .collect()
}

/// D-135 (review bug 2): refuse a session, report or log path that is one of
/// the image's `inputs`, or that is the same file as another of these paths.
/// `lazare image` has had this check (`refuse_same_file`) since D-132; a scan
/// that wrote its session or report over the evidence image destroyed it
/// while still finishing normally through the already open handle.
fn refuse_scan_outputs_over(args: &ScanArgs, inputs: &[PathBuf]) -> Result<()> {
    let files = scan_file_paths(args);
    for (flag, path) in &files {
        if *flag == "--resume" {
            continue;
        }
        imaging::refuse_same_file(inputs, path, "image")
            .with_context(|| format!("{flag} would overwrite the input image"))?;
    }
    for (i, (first_flag, first)) in files.iter().enumerate() {
        for (flag, path) in files.iter().skip(i + 1) {
            let label = format!("{first_flag} file");
            imaging::refuse_same_file(&[first.to_path_buf()], path, &label)
                .with_context(|| format!("{first_flag} and {flag} name the same file"))?;
        }
    }
    Ok(())
}

/// D-135 (review bug 2): the check above, against every file that backs the
/// opened image (each split, E01, VHD or VMDK segment, not just the named one).
fn refuse_scan_outputs_over_backing_files(
    args: &ScanArgs,
    image: &crate::io::OpenedImage,
) -> Result<()> {
    let backing: Vec<PathBuf> = image
        .identity
        .as_ref()
        .map(|identity| identity.files().iter().map(|f| f.path.clone()).collect())
        .unwrap_or_default();
    refuse_scan_outputs_over(args, &backing)
}

fn write_reports(report: &scan::ScanReport, args: &ScanArgs) -> Result<()> {
    if let Some(path) = &args.json_report {
        report::write_json_with_sync(report, path, args.report_schema, args.sync)?;
        ui::info(format_args!("JSON report: {}", path.display()));
    }
    if let Some(path) = &args.csv_report {
        report::write_csv_with_sync(report, path, args.sync)?;
        ui::info(format_args!("CSV report : {}", path.display()));
    }
    if let Some(path) = &args.html_report {
        // D-135 (review bug 3): one preview decode is bounded like one
        // decode validator, and never by more than `--max-memory`.
        let validator = if args.max_validator_memory == 0 {
            DEFAULT_MAX_VALIDATOR_MEMORY
        } else {
            args.max_validator_memory
        };
        let html = crate::html::HtmlOptions {
            max_decode_memory: validator.min(args.max_memory),
            sync: args.sync,
            ..crate::html::HtmlOptions::default()
        };
        let summary = crate::html::write_html_report(report, path, &html)?;
        ui::info(format_args!(
            "HTML report: {} ({} file(s), {} preview(s))",
            path.display(),
            summary.cards,
            summary.thumbnails
        ));
    }
    Ok(())
}

fn validate_scan_args(args: &ScanArgs) -> Result<()> {
    if !args.fragment_recovery
        && (args.max_gap != DEFAULT_MAX_GAP_CLUSTERS
            || args.max_frag_candidates != DEFAULT_MAX_FRAG_CANDIDATES as u64
            || args.frag_time_limit != DEFAULT_FRAG_TIME_LIMIT_MS
            || args.max_fragments != DEFAULT_MAX_FRAGMENTS as u64)
    {
        bail!("B-06 limits require --fragment-recovery");
    }
    if args.image_reassembly && !args.fragment_recovery {
        bail!("--image-reassembly requires --fragment-recovery");
    }
    if args.free_stream && args.no_fs {
        bail!("--free-stream requires filesystem detection (remove --no-fs)");
    }
    if args.free_stream && args.mode == ScanMode::Allocated {
        bail!("--free-stream cannot be combined with --mode allocated");
    }
    if args.metadata && args.no_fs {
        bail!("--metadata requires filesystem detection (remove --no-fs)");
    }
    if args.metadata && args.mode == ScanMode::Allocated {
        bail!("--metadata cannot be combined with --mode allocated");
    }
    Ok(())
}

#[derive(Default)]
struct ScanSelection {
    volumes: Vec<FsInfo>,
    extra: Vec<Extent>,
    volume_rows: Vec<VolumeSummary>,
    regions: Vec<crate::fs::Region>,
    warnings: Vec<Warning>,
}

fn forced_offset_selection(
    args: &ScanArgs,
    source: &dyn crate::io::ImageSource,
    len: u64,
    off: u64,
) -> Result<ScanSelection> {
    // Forced boot-sector offset: a single volume, no partition table
    // interpretation, therefore no region accounting (user opt-out).
    let mut selection = ScanSelection::default();
    let f =
        fs::detect_guarded(source, len, Some(off), None).context("filesystem detection failed")?;
    selection
        .volume_rows
        .push(VolumeSummary::from_fs(1, &f, true));
    selection.volumes.push(f.clone());
    // A forced offset opts out of partition accounting, but H-27 still
    // reports the real allocation extents of that single volume.
    let single = fs::VolumeSet {
        volumes: vec![f],
        partitions: Vec::new(),
        unsupported: Vec::new(),
        errors: Vec::new(),
        gaps: Vec::new(),
        superfloppy: true,
        image_len: len,
    };
    let whole = args.mode == ScanMode::Raw;
    let scans_free = matches!(args.mode, ScanMode::Auto | ScanMode::Unallocated);
    let scans_alloc = args.mode == ScanMode::Allocated;
    let (_, planned) = scan::plan_extents(args.mode, &selection.volumes, &[], len)?;
    selection.regions = single.regions_with_plan(fs::RegionPlanSpec {
        selected: &selection.volumes,
        whole_image_scanned: whole,
        scans_free,
        scans_allocated: scans_alloc,
        include_gaps: false,
        plan: &planned,
        max_regions: args.max_regions,
    });
    Ok(selection)
}

fn detection_failure_selection(
    args: &ScanArgs,
    set: &fs::VolumeSet,
    len: u64,
    include_gaps: bool,
) -> Result<ScanSelection> {
    // The fallback reads the whole image, so every region of the failed
    // detection is still scanned.
    let volume_rows = set
        .volumes
        .iter()
        .enumerate()
        .map(|(i, v)| VolumeSummary::from_fs(i + 1, v, true))
        .collect();
    let (_, planned) = scan::plan_extents(ScanMode::Raw, &[], &[], len)?;
    let regions = set.regions_with_plan(fs::RegionPlanSpec {
        selected: &[],
        whole_image_scanned: true,
        scans_free: false,
        scans_allocated: false,
        include_gaps,
        plan: &planned,
        max_regions: args.max_regions,
    });
    Ok(ScanSelection {
        volume_rows,
        regions,
        ..ScanSelection::default()
    })
}

fn append_not_scanned_warnings(
    selection: &mut ScanSelection,
    set: &fs::VolumeSet,
    include_gaps: bool,
    whole_image: bool,
) {
    // A-07: say out loud what this run does not read.
    if whole_image {
        return;
    }
    for v in &set.volumes {
        let chosen = selection
            .volumes
            .iter()
            .any(|s| s.offset == v.offset && s.length == v.length);
        if !chosen {
            selection.warnings.push(Warning::new(
                "VOLUME_NOT_SCANNED",
                format!(
                    "{} at byte {} ({}) was not scanned; \
                 use --partition all to scan every volume",
                    v.partition_index
                        .map_or_else(|| "volume".into(), |i| format!("partition {i}")),
                    v.offset,
                    human_size(v.length)
                ),
            ));
        }
    }
    if include_gaps {
        return;
    }
    for p in &set.unsupported {
        let detail = set.errors.iter().find(|e| e.partition_index == p.index);
        selection.warnings.push(Warning::new(
            "VOLUME_UNSUPPORTED",
            format!(
                "partition {} (type {}, byte {}) was not scanned: \
             no supported FAT12/16/32, exFAT or NTFS filesystem{}; \
             use --include-gaps to scan it raw",
                p.index,
                p.type_name,
                p.byte_offset(512),
                detail.map(|d| format!(" ({d})")).unwrap_or_default()
            ),
        ));
    }
    if !set.gaps.is_empty() {
        let total: u64 = set.gaps.iter().map(|g| g.len).sum();
        selection.warnings.push(Warning::new(
            "GAP_NOT_SCANNED",
            format!(
                "{} image region(s) outside every partition \
             ({} in total) were not scanned; use --include-gaps",
                set.gaps.len(),
                human_size(total)
            ),
        ));
    }
}

fn selected_volumes_selection(
    args: &ScanArgs,
    set: &fs::VolumeSet,
    selected: Vec<FsInfo>,
    len: u64,
    include_gaps: bool,
) -> Result<ScanSelection> {
    let mut selection = ScanSelection {
        volumes: selected,
        ..ScanSelection::default()
    };
    if include_gaps {
        selection.extra = set.unscanned_extents();
    }
    let whole_image = args.mode == ScanMode::Raw;
    let scans_free = matches!(args.mode, ScanMode::Auto | ScanMode::Unallocated);
    let scans_alloc = args.mode == ScanMode::Allocated;
    selection.volume_rows = set
        .volumes
        .iter()
        .enumerate()
        .map(|(i, v)| {
            let chosen = selection
                .volumes
                .iter()
                .any(|s| s.offset == v.offset && s.length == v.length);
            VolumeSummary::from_fs(i + 1, v, whole_image || chosen)
        })
        .collect();
    let (_, planned) = scan::plan_extents(args.mode, &selection.volumes, &selection.extra, len)?;
    selection.regions = set.regions_with_plan(fs::RegionPlanSpec {
        selected: &selection.volumes,
        whole_image_scanned: whole_image,
        scans_free,
        scans_allocated: scans_alloc,
        include_gaps,
        plan: &planned,
        max_regions: args.max_regions,
    });
    append_not_scanned_warnings(&mut selection, set, include_gaps, whole_image);
    Ok(selection)
}

fn detect_all_selection(
    args: &ScanArgs,
    source: &dyn crate::io::ImageSource,
    len: u64,
    needs_fs: bool,
    include_gaps: bool,
) -> Result<ScanSelection> {
    let selection_kind = args.partition.unwrap_or(PartitionSel::All);
    let explicit = args.partition.is_some();
    match fs::detect_all_guarded(source, len) {
        Err(e) => {
            if explicit || needs_fs {
                return Err(e).context("filesystem detection failed");
            }
            let mut selection = ScanSelection::default();
            selection.warnings.push(Warning::new(
                "FS_DETECTION_FAILED",
                format!("filesystem detection failed; used raw scan: {e:#}"),
            ));
            Ok(selection)
        }
        Ok(set) => {
            let mut selection = ScanSelection::default();
            // H-26: a recognised but unparsable volume is a degraded run,
            // even when another volume parsed and the scan can continue.
            for error in &set.errors {
                selection.warnings.push(Warning::new(
                    "VOLUME_PARSE_FAILED",
                    format!(
                        "partition {} at byte {} could not be parsed: {}",
                        error.partition_index, error.offset, error.reason
                    ),
                ));
            }
            match fs::select_volumes(&set, selection_kind) {
                Err(e) => {
                    if explicit || needs_fs {
                        return Err(e).context("filesystem detection failed");
                    }
                    let mut failed = detection_failure_selection(args, &set, len, include_gaps)?;
                    let mut warnings = std::mem::take(&mut selection.warnings);
                    warnings.push(Warning::new(
                        "FS_DETECTION_FAILED",
                        format!("filesystem detection failed; used raw scan: {e:#}"),
                    ));
                    failed.warnings = warnings;
                    Ok(failed)
                }
                Ok(selected) => {
                    let mut selected =
                        selected_volumes_selection(args, &set, selected, len, include_gaps)?;
                    let mut warnings = std::mem::take(&mut selection.warnings);
                    warnings.append(&mut selected.warnings);
                    selected.warnings = warnings;
                    Ok(selected)
                }
            }
        }
    }
}

fn select_scan_regions(
    args: &ScanArgs,
    source: &dyn crate::io::ImageSource,
    len: u64,
) -> Result<ScanSelection> {
    let needs_fs = matches!(args.mode, ScanMode::Unallocated | ScanMode::Allocated);
    // A-07 step 2: gaps are included by default; `--no-gaps` restores the
    // historical step-1 behaviour. `--include-gaps` remains accepted for
    // scripts written against the old CLI.
    let include_gaps = args.include_gaps || !args.no_gaps;

    let mut selection = if args.no_fs {
        if needs_fs {
            bail!("--no-fs is incompatible with --mode unallocated/allocated");
        }
        // No detection: the user opted out of filesystem and region accounting.
        ScanSelection::default()
    } else if let Some(off) = args.offset {
        forced_offset_selection(args, source, len, off)?
    } else {
        detect_all_selection(args, source, len, needs_fs, include_gaps)?
    };

    for volume in &selection.volumes {
        if let Some(note) = volume.details.get("boot_sector") {
            selection.warnings.push(Warning::new(
                "FS_BOOT_BACKUP_USED",
                format!(
                    "the primary boot sector of the {} volume at byte {} is unusable; \
                     its metadata was read through the {note}",
                    volume.kind, volume.offset
                ),
            ));
        }
    }
    if args.mode == ScanMode::Raw && !selection.volumes.is_empty() {
        selection.warnings.push(Warning::new(
            "RAW_SCANS_ALLOCATED",
            "raw mode also scans allocated clusters",
        ));
    }

    // No filesystem metadata (or detection failed outright): the scanner
    // reads whole-image extents, so report them as scanned gap regions rather
    // than leaving `regions[]` empty (H-27).
    if selection.regions.is_empty() {
        let (_, planned) =
            scan::plan_extents(args.mode, &selection.volumes, &selection.extra, len)?;
        selection.regions = planned
            .iter()
            .enumerate()
            .map(|(extent_id, extent)| fs::Region {
                kind: fs::RegionKind::Gap,
                offset: extent.offset,
                len: extent.len,
                scanned: true,
                partition_index: None,
                may_contain_allocated: false,
                extent_id: Some(extent_id),
                summarized: false,
            })
            .collect();
    }
    Ok(selection)
}

fn build_scan_options(
    args: &ScanArgs,
    include_gaps: bool,
    image_sha256: Option<String>,
    image_mtime: Option<u64>,
    input_format: String,
    input_physical_size: u64,
) -> (ScanOptions, ScanContext) {
    let opts = ScanOptions {
        types: args.types.clone(),
        mode: args.mode,
        min_size: args.min_size,
        max_size: args.max_size,
        max_truncated_size: if args.max_truncated_size == 0 {
            u64::MAX
        } else {
            args.max_truncated_size
        },
        max_memory: args.max_memory,
        max_validator_memory: args.max_validator_memory,
        chunk_size: args.chunk_size,
        threads: args.threads,
        min_score: args.min_score,
        repair: args.repair,
        score_repaired: args.repair_rescore || !args.no_repair_rescore,
        complete_only: args.complete_only,
        verified_only: args.verified_only,
        pdf_eof: args.pdf_eof,
        dedupe_hashes: args.dedupe_hashes,
        suppress_nested: !args.keep_nested,
        validate: args.validate,
        align: args.align,
        sync: args.sync,
        force: args.force,
        quiet: args.quiet,
        verbose: args.verbose > 0,
        manifest: args.manifest,
        partition: args.partition.unwrap_or(PartitionSel::All).to_string(),
        include_gaps,
        max_candidates: args.max_candidates,
        max_work_per_candidate: args.max_work_per_candidate,
        max_output: args.max_output,
        time_budget: std::time::Duration::from_secs(args.time_budget),
        max_regions: args.max_regions,
        fragment_recovery: args.fragment_recovery,
        max_gap: args.max_gap,
        max_frag_candidates: args.max_frag_candidates as usize,
        frag_time_limit: std::time::Duration::from_millis(args.frag_time_limit),
        max_fragments: usize::try_from(args.max_fragments).unwrap_or(DEFAULT_MAX_FRAGMENTS),
        image_reassembly: args.image_reassembly,
        free_stream: args.free_stream,
        metadata: args.metadata,
        metadata_history: history_sources(&args.metadata_history),
        index_reassembly: args.index_reassembly,
    };
    let ctx = ScanContext {
        argv: std::env::args().collect(),
        case_id: args.case_id.clone(),
        examiner: args.examiner.clone(),
        image_sha256,
        image_mtime,
        input_format,
        input_physical_size: Some(input_physical_size),
        session: crate::session::SessionSpec {
            save: args.save_session.clone(),
            resume: args.resume.clone(),
        },
    };
    (opts, ctx)
}

/// The run configuration shown before the scan starts.
fn config_rows(args: &ScanArgs, image: &OpenedImage, volumes: &[FsInfo]) -> Vec<(String, String)> {
    let mut rows = vec![
        // The banner (with the version) exists only on a terminal; the old
        // one-line header carried the version on every run.
        ("Version".to_string(), env!("CARGO_PKG_VERSION").to_string()),
        ("Input".to_string(), image.display.clone()),
        (
            "Size".to_string(),
            format!("{} ({} bytes)", human_size(image.len), image.len),
        ),
        ("Format".to_string(), image.format.as_str().to_string()),
    ];
    if volumes.is_empty() {
        let state = if args.no_fs {
            "not detected (--no-fs)"
        } else {
            "none detected (raw scan)"
        };
        rows.push(("Filesystem".to_string(), state.to_string()));
    }
    for (i, f) in volumes.iter().enumerate() {
        let key = if i == 0 { "Filesystem" } else { "" };
        let text = format!(
            "{} at offset {} ({})",
            f.kind,
            f.offset,
            human_size(f.length)
        );
        rows.push((key.to_string(), text));
    }
    let types: Vec<&str> = args.types.iter().map(|t| t.label()).collect();
    let mode = format!(
        "{}{}",
        args.mode.as_str(),
        if args.repair { " + repair" } else { "" }
    );
    let threads = if args.threads == 0 {
        let cpus = std::thread::available_parallelism().map_or(4, std::num::NonZero::get);
        format!("{cpus} (auto)")
    } else {
        args.threads.to_string()
    };
    rows.push(("Signatures".to_string(), types.join(", ")));
    rows.push(("Mode".to_string(), mode));
    rows.push(("Output".to_string(), args.output.display().to_string()));
    rows.push((
        "Threads".to_string(),
        format!("{threads}, chunk {}", human_size(args.chunk_size)),
    ));
    rows
}

/// Print the configuration block and one line per detected filesystem.
fn announce_scan(args: &ScanArgs, image: &OpenedImage, volumes: &[FsInfo]) {
    ui::config(config_rows(args, image, volumes));
    for volume in volumes {
        announce_fs(volume);
    }
}

fn unreadable_warning(regions: &[UnreadableRegion]) -> Option<Warning> {
    if regions.is_empty() {
        return None;
    }
    Some(Warning::new(
        "UNREADABLE_REGION",
        format!(
            "{} source byte range(s) could not be read; affected outputs are not verified",
            regions.len()
        ),
    ))
}

/// Inputs to the schema-valid partial report left behind by a read-error
/// abort, grouped for H-22 without changing warning or write order.
struct AbortReportSpec<'a, 'b> {
    input: &'a scan::ScanInput<'b>,
    opts: &'a ScanOptions,
    ctx: &'a ScanContext,
    args: &'a ScanArgs,
    warnings: Vec<Warning>,
    volume_rows: Vec<VolumeSummary>,
    regions: Vec<crate::fs::Region>,
    unreadable_regions: &'a [UnreadableRegion],
}

fn write_abort_partial_report(spec: AbortReportSpec<'_, '_>) -> Result<()> {
    let AbortReportSpec {
        input,
        opts,
        ctx,
        args,
        mut warnings,
        volume_rows,
        regions,
        unreadable_regions,
    } = spec;
    // `abort` intentionally returns exit 1, but the run must still leave a
    // schema-valid partial report when unreadable bytes were the reason it
    // stopped.
    if args.on_read_error != OnReadError::Abort || unreadable_regions.is_empty() {
        return Ok(());
    }
    let Some(first) = unreadable_regions.first() else {
        return Ok(());
    };
    let reason = first.detail.as_deref().unwrap_or(&first.reason);
    warnings.push(Warning::new(
        "READ_ABORTED",
        format!(
            "scan aborted at byte {} after an unreadable source range: {reason}",
            first.offset
        ),
    ));
    let mut partial = scan::partial_report(input, opts, ctx, warnings);
    partial.volumes = volume_rows;
    partial.regions = regions;
    write_reports(&partial, args)
}

fn finish_scan_report(
    mut report: scan::ScanReport,
    args: &ScanArgs,
    volume_rows: Vec<VolumeSummary>,
    regions: Vec<crate::fs::Region>,
    warnings: Vec<Warning>,
    interrupt: &scan::Interrupt,
) -> Result<i32> {
    // A-07: every detected volume and region, with whether this run read it.
    report.volumes = volume_rows;
    report.regions = regions;
    report.warnings.extend(warnings);
    scan::announce_remaining_findings(&report);
    for warning in &report.warnings {
        ui::warn(format_args!(
            "warning[{}]: {}",
            warning.code, warning.message
        ));
    }
    scan::print_results(&report);
    write_reports(&report, args)?;
    if args.json {
        for line in report::ndjson_lines(&report) {
            ui::out_line(format_args!("{line}"));
        }
    }
    scan::print_footer(&report);
    let incomplete = report.warnings.iter().any(super::scan::Warning::incomplete);
    Ok(scan_exit_code(report.interrupted, incomplete, interrupt))
}

/// Exit status once the report is on disk (A-07, H-28, H-60/Q24).
///
/// `interrupt.forced()` is read here, after the report was written, and not at
/// the post-scan sample that only decides whether the optional passes run
/// (D-123). A second SIGINT that lands during `--free-stream`, `--metadata`,
/// the summary or the report write used to be missed by that single early
/// sample, so two signals gave 4 or 130 depending on their timing.
///
/// Precedence: a second signal (130, the output temps and the report are
/// already settled, so there is no further stage to skip) beats SIGINT
/// (H-28, 4), which beats the generic incomplete exit (3, evidence left
/// unscanned).
fn scan_exit_code(interrupted: bool, incomplete: bool, interrupt: &scan::Interrupt) -> i32 {
    if interrupt.forced() {
        130
    } else if interrupted {
        4
    } else if incomplete {
        3
    } else {
        0
    }
}

/// H-27: run the unchanged scan pipeline over one volume's free-space stream.
/// The logical source is a read-only adapter; coordinate translation happens
/// when the results are merged back into the physical report.
fn run_free_stream_pass<'a>(
    physical: &'a dyn crate::io::ImageSource,
    volume: &FsInfo,
    base_opts: &ScanOptions,
    ctx: &ScanContext,
    interrupt: scan::Interrupt,
    temp_dir: &'a Path,
) -> Result<(FreeStreamSource<'a>, Option<ScanReport>)> {
    let stream = FreeStreamSource::new(physical, &volume.free_extents);
    if stream.is_empty() {
        return Ok((stream, None));
    }
    // The nested scan writes into a scratch directory with logical offsets;
    // its files are announced when they are merged into the real output.
    let _mute = ui::mute_findings();
    let mut opts = base_opts.clone();
    opts.mode = ScanMode::Raw;
    opts.free_stream = false;
    let unreadable: RegionLog = Arc::new(Mutex::new(Vec::new()));
    let input = scan::ScanInput {
        source: &stream,
        image: "free-stream",
        image_identity: None,
        image_len: stream.len(),
        volumes: &[],
        extra_extents: &[],
        out_dir: temp_dir,
        unreadable_regions: &unreadable,
        skip_unreadable: false,
        interrupt: Some(interrupt),
    };
    // The nested scan reads a logical stream, not the image a session
    // describes, so it never saves or resumes one.
    let nested_ctx = ScanContext {
        session: crate::session::SessionSpec::default(),
        ..ctx.clone()
    };
    let report = scan::run_scan(&input, &opts, &nested_ctx)?;
    Ok((stream, Some(report)))
}

/// H-27: translate the free-stream report into physical image coordinates and
/// merge it into the physical report. Results already produced by the normal
/// pass are removed by SHA-256, not by name or offset.
fn merge_free_stream_report(
    report: &mut ScanReport,
    stream_report: ScanReport,
    stream: &FreeStreamSource<'_>,
    volume: &FsInfo,
    mode: ScanMode,
    temp_dir: &Path,
    out_dir: &Path,
) -> Result<()> {
    use std::collections::HashSet;

    let mut known = report
        .files
        .iter()
        .map(|file| file.sha256.clone())
        .collect::<HashSet<_>>();
    let mut seq = report.files.len() as u64 + 1;
    let mut added = 0usize;
    let mut duplicates = 0usize;
    let mut copied_bytes = 0u64;

    for mut file in stream_report.files {
        if !known.insert(file.sha256.clone()) {
            duplicates += 1;
            continue;
        }
        // The temporary output was named from the logical free-stream offset;
        // preserve that name for the source path while reporting physical
        // coordinates to the examiner.
        let stream_name = file.path.clone();
        let physical_offset = stream.map_offset(file.offset).unwrap_or(file.offset);
        let physical_fragments: Vec<Extent> = if file.source == "bgc" && !file.fragments.is_empty()
        {
            file.fragments
                .iter()
                .flat_map(|fragment| {
                    stream
                        .physical_ranges(fragment.offset, fragment.len)
                        .into_iter()
                })
                .collect()
        } else {
            stream.physical_ranges(file.offset, file.carved_size.max(1))
        };
        file.fragments = physical_fragments
            .into_iter()
            .map(|extent| Fragment {
                offset: extent.offset,
                len: extent.len,
            })
            .collect();
        file.offset = physical_offset;
        file.source = "free-stream".to_string();
        let (lba, cluster, partition_index) =
            free_stream_allocation_metadata(physical_offset, volume);
        file.lba = lba;
        file.cluster = cluster;
        file.allocated = match mode {
            ScanMode::Allocated => Some(true),
            _ => Some(false),
        };
        file.partition_index = partition_index;

        let filename = format!(
            "{:05}_{}_{:016x}.{}",
            seq,
            file.file_type.ext(),
            physical_offset,
            file.file_type.ext()
        );
        let src = temp_dir.join(&stream_name);
        let dst = out_dir.join(&filename);
        std::fs::copy(&src, &dst).with_context(|| {
            format!("cannot copy free-stream result '{stream_name}' to '{filename}'")
        })?;
        copied_bytes = copied_bytes.saturating_add(file.size);
        file.path = filename;
        file.seq = seq;
        report.files.push(file);
        added += 1;
        seq += 1;
    }

    report.bytes_scanned = report
        .bytes_scanned
        .saturating_add(stream_report.bytes_scanned);
    report.duration_ms = report.duration_ms.saturating_add(stream_report.duration_ms);
    report.stats.candidates = report
        .stats
        .candidates
        .saturating_add(stream_report.stats.candidates);
    report.stats.carved = report.stats.carved.saturating_add(added);
    report.stats.duplicate_hashes = report
        .stats
        .duplicate_hashes
        .saturating_add(duplicates + usize::from(stream_report.stats.duplicate_hashes > 0));
    report.stats.bytes_written = report.stats.bytes_written.saturating_add(copied_bytes);
    report.stats.truncated = report
        .stats
        .truncated
        .saturating_add(stream_report.stats.truncated);
    report.stats.repaired = report
        .stats
        .repaired
        .saturating_add(stream_report.stats.repaired);
    report.warnings.extend(stream_report.warnings);
    report.internal_errors.extend(stream_report.internal_errors);
    report.nondeterministic_stop |= stream_report.nondeterministic_stop;
    report.interrupted |= stream_report.interrupted;
    report.warnings.push(Warning::new(
        "FREE_STREAM",
        format!(
            "free-space stream pass added {added} file(s) and suppressed {duplicates} duplicate(s)"
        ),
    ));
    Ok(())
}

fn free_stream_allocation_metadata(
    offset: u64,
    volume: &FsInfo,
) -> (u64, Option<u64>, Option<usize>) {
    let lba = offset / u64::from(volume.bytes_per_sector.max(1));
    let cluster = offset.checked_sub(volume.data_start).and_then(|rel| {
        if volume.cluster_size == 0 || rel % volume.cluster_size != 0 {
            return None;
        }
        let index = rel / volume.cluster_size;
        Some(match volume.kind {
            fs::FsKind::Ntfs => index,
            _ => index.saturating_add(2),
        })
    });
    (lba, cluster, volume.partition_index)
}

/// H-28/H-29: attach additive metadata fields to matching rows and append new
/// metadata-only rows. Existing rows and their output order are never changed.
fn merge_metadata_report(
    report: &mut ScanReport,
    results: Vec<MetadataResult>,
    stats: MetadataPassStats,
    warnings: Vec<Warning>,
) {
    let mut added_bytes = 0u64;
    for result in results {
        // D-151: a new row that extends a carved prefix is cross-referenced
        // from the carved row; neither row nor file is changed otherwise.
        if let Some(row) = result.extends.and_then(|index| report.files.get_mut(index)) {
            row.metadata_notes
                .get_or_insert_with(Vec::new)
                .push(format!("extended_by_seq_{}", result.file.seq));
        }
        match result
            .attach_to
            .and_then(|index| report.files.get_mut(index))
        {
            Some(row) => {
                row.original_name = result.file.original_name;
                row.mtime = result.file.mtime;
                row.contiguous_assumed = result.file.contiguous_assumed;
                row.overwritten_clusters = result.file.overwritten_clusters;
                row.metadata_notes = result.file.metadata_notes;
                row.sparse_bytes = result.file.sparse_bytes;
                row.notes.extend(result.file.notes);
                row.validation_checks.extend(result.file.validation_checks);
            }
            None => {
                added_bytes = added_bytes.saturating_add(result.file.carved_size);
                report.files.push(result.file);
            }
        }
    }
    report.stats.candidates = report.stats.candidates.saturating_add(stats.candidates);
    report.stats.carved = report.stats.carved.saturating_add(stats.added);
    report.stats.bytes_written = report.stats.bytes_written.saturating_add(added_bytes);
    report.warnings.extend(warnings);
    let mft = if stats.mft_scanned == 0 && stats.mft_skipped == 0 && stats.mft_unscanned == 0 {
        String::new()
    } else {
        format!(
            "; NTFS $MFT records: {} scanned, {} skipped, {} unscanned",
            stats.mft_scanned, stats.mft_skipped, stats.mft_unscanned
        )
    };
    let limited = if stats.clipped == 0 && stats.extended == 0 {
        String::new()
    } else {
        format!(
            "; {} file(s) clipped by a size or memory limit, {} extend a carved prefix",
            stats.clipped, stats.extended
        )
    };
    report.warnings.push(Warning::new(
        "METADATA",
        format!(
            "deleted-metadata pass examined {} candidate(s), added {} file(s), \
             annotated {} existing row(s) and suppressed {} duplicate(s){}{}",
            stats.candidates, stats.added, stats.attached, stats.duplicates, limited, mft
        ),
    ));
}

struct FreeStreamRunSpec<'a> {
    physical: &'a dyn crate::io::ImageSource,
    volumes: &'a [FsInfo],
    opts: &'a ScanOptions,
    ctx: &'a ScanContext,
    mode: ScanMode,
    out_dir: &'a Path,
}

fn apply_free_stream_pass(
    report: &mut ScanReport,
    spec: FreeStreamRunSpec<'_>,
    interrupt: scan::Interrupt,
) -> Result<()> {
    if spec.volumes.len() != 1 {
        bail!("--free-stream requires exactly one selected volume; use --partition <N>");
    }
    let temp = tempfile::tempdir().context("cannot create free-stream work directory")?;
    let volume = spec
        .volumes
        .first()
        .context("--free-stream has no selected volume")?;
    let (stream, stream_report) = run_free_stream_pass(
        spec.physical,
        volume,
        spec.opts,
        spec.ctx,
        interrupt,
        temp.path(),
    )?;
    if let Some(stream_report) = stream_report {
        merge_free_stream_report(
            report,
            stream_report,
            &stream,
            volume,
            spec.mode,
            temp.path(),
            spec.out_dir,
        )?;
    }
    Ok(())
}

/// H-43: metadata reads can discover unreadable regions after the initial
/// snapshot; report them and keep the exit code honest.
fn refresh_metadata_regions(
    report: &mut ScanReport,
    regions: &crate::io::RegionLog,
    warnings: &mut Vec<Warning>,
) {
    let refreshed: Vec<UnreadableRegion> = match regions.lock() {
        Ok(regions) => regions.clone(),
        Err(_) => Vec::new(),
    };
    report.unreadable_regions = refreshed.clone();
    warnings.retain(|warning| warning.code != "UNREADABLE_REGION");
    if let Some(warning) = unreadable_warning(&refreshed) {
        warnings.push(warning);
    }
}

fn apply_metadata_pass(
    report: &mut ScanReport,
    source: &dyn crate::io::ImageSource,
    volumes: &[FsInfo],
    opts: &ScanOptions,
    out_dir: &Path,
    unreadable_regions: &crate::io::RegionLog,
    on_read_error: OnReadError,
) -> Result<()> {
    if volumes.is_empty() {
        bail!("--metadata requires at least one selected volume");
    }
    let start_seq = report.files.len() as u64 + 1;
    let mut known = report
        .files
        .iter()
        .map(|file| file.sha256.clone())
        .collect::<std::collections::HashSet<_>>();
    let initial_output_bytes = report.stats.bytes_written;
    let (results, stats, metadata_warnings) = scan::run_metadata_pass(scan::MetadataPassSpec {
        source,
        volumes,
        existing: &report.files,
        opts,
        out_dir,
        start_seq,
        known: &mut known,
        initial_output_bytes,
        reads: crate::fs::MetadataReads {
            regions: Some(unreadable_regions),
            on_read_error,
        },
    })?;
    merge_metadata_report(report, results, stats, metadata_warnings);
    if opts.manifest {
        // H-57: the metadata pass can add files after the scan's manifest; a
        // manifest failure must not discard the report index.
        if let Err(error) = scan::write_manifest_with_sync(out_dir, &report.files, opts.sync) {
            report.warnings.push(Warning::new(
                "OUTPUT_WRITE_FAILED",
                format!("cannot write SHA256SUMS: {error:#}"),
            ));
        }
    }
    Ok(())
}

/// H-55: container limits plus SIGINT / `--time-budget` polling for the open
/// phase. Returns the options and the instant the budget started.
fn scan_open_options(
    args: &ScanArgs,
    interrupt: &scan::Interrupt,
) -> (OpenOptions, std::time::Instant) {
    let open_started = std::time::Instant::now();
    let open_deadline = (args.time_budget > 0)
        .then(|| open_started + std::time::Duration::from_secs(args.time_budget));
    let open_interrupt = interrupt.clone();
    let options = OpenOptions {
        allow_external_extents: args.allow_external_extents,
        on_read_error: args.on_read_error,
        max_stdin_bytes: args.max_stdin_bytes,
        spool_dir: args.spool_dir.clone(),
        vhd_sector_bitmap: args.vhd_sector_bitmap,
        container: ContainerLimits {
            max_sections: args.max_container_sections,
            max_bytes: args.max_memory,
            stop: Some(Box::new(move || {
                open_interrupt.requested()
                    || open_deadline.is_some_and(|deadline| std::time::Instant::now() >= deadline)
            })),
        },
    };
    (options, open_started)
}

/// L8/D-125: a stop that ends the open phase (a large E01 parse) has scanned
/// nothing and has no report to write, so it exits with the stop's own status
/// instead of the generic runtime error (1): 130 after a second SIGINT, 4
/// after one, 3 when `--time-budget` expired (opening counts against it).
fn open_stopped_outcome(interrupt: &scan::Interrupt, time_budget: u64) -> (i32, String) {
    if interrupt.forced() {
        (
            130,
            "interrupted twice while opening the image; nothing was scanned and no report \
             was written"
                .to_string(),
        )
    } else if interrupt.requested() {
        (
            4,
            "interrupted while opening the image; nothing was scanned and no report was written"
                .to_string(),
        )
    } else {
        (
            3,
            format!(
                "warning[TIME_LIMIT]: --time-budget of {time_budget} s expired while opening \
                 the image (opening counts against it); nothing was scanned and no report \
                 was written"
            ),
        )
    }
}

/// How opening the scan image ended: ready, or ended by a stop (L8, D-125).
enum Opening {
    Ready(OpenedImage),
    /// The exit status of the stop; its message is already on stderr.
    Stopped(i32),
}

/// Opens the scan image. A stop that lands while it opens is not an error: it
/// reports itself and returns the exit status for `scan` to end with.
fn open_scan_image(
    args: &ScanArgs,
    options: &OpenOptions,
    interrupt: &scan::Interrupt,
) -> Result<Opening> {
    match open_image_with_options(&args.image, args.input_format, options) {
        Ok(image) => Ok(Opening::Ready(image)),
        Err(error) if error.downcast_ref::<crate::image::OpenStopped>().is_some() => {
            let (code, message) = open_stopped_outcome(interrupt, args.time_budget);
            ui::warn(format_args!("{message}"));
            Ok(Opening::Stopped(code))
        }
        Err(error) => Err(error),
    }
}

fn scan(args: ScanArgs) -> Result<i32> {
    validate_scan_args(&args)?;
    ui::banner();
    let interrupt = scan::install_interrupt_handler()?;
    let (options, open_started) = scan_open_options(&args, &interrupt);
    let image = match open_scan_image(&args, &options, &interrupt)? {
        Opening::Ready(image) => image,
        Opening::Stopped(code) => return Ok(code),
    };
    refuse_scan_outputs_over_backing_files(&args, &image)?;
    let len = image.len;
    let source = image.source.as_ref();
    let selection = select_scan_regions(&args, source, len)?;
    announce_scan(&args, &image, &selection.volumes);

    let image_mtime = image
        .identity
        .as_ref()
        .and_then(super::image::SourceIdentity::initial_mtime);
    let image_sha256 = if args.hash_image {
        ui::info(format_args!("hashing source image (SHA-256)..."));
        Some(sha256_source(source)?)
    } else {
        None
    };

    let input_format = image.format.as_str().to_string();
    let input_physical_size = image
        .identity
        .as_ref()
        .map_or(len, crate::io::SourceIdentity::initial_size);
    let (mut opts, ctx) = build_scan_options(
        &args,
        args.include_gaps || !args.no_gaps,
        image_sha256,
        image_mtime,
        input_format,
        input_physical_size,
    );
    // H-55: opening counts against --time-budget; a scan that starts after the
    // deadline stops on its first check instead of inheriting a fresh budget.
    if args.time_budget > 0 {
        let remaining = opts.time_budget.saturating_sub(open_started.elapsed());
        opts.time_budget = if remaining.is_zero() {
            std::time::Duration::from_nanos(1)
        } else {
            remaining
        };
    }
    let input = scan::ScanInput {
        source,
        image: &image.display,
        image_identity: image.identity.as_ref(),
        image_len: len,
        volumes: &selection.volumes,
        extra_extents: &selection.extra,
        out_dir: &args.output,
        unreadable_regions: &image.unreadable_regions,
        skip_unreadable: args.on_read_error == OnReadError::Skip,
        interrupt: Some(interrupt.clone()),
    };
    let run_result = scan::run_scan(&input, &opts, &ctx);
    let unreadable_regions: Vec<UnreadableRegion> = match image.unreadable_regions.lock() {
        Ok(regions) => regions.clone(),
        Err(_) => Vec::new(),
    };
    let mut warnings = selection.warnings;
    for notice in &image.warnings {
        warnings.push(Warning::new(&notice.code, notice.message.clone()));
    }
    if let Some(warning) = unreadable_warning(&unreadable_regions) {
        warnings.push(warning);
    }

    let report = match run_result {
        Ok(report) => report,
        Err(err) => {
            write_abort_partial_report(AbortReportSpec {
                input: &input,
                opts: &opts,
                ctx: &ctx,
                args: &args,
                warnings,
                volume_rows: selection.volume_rows,
                regions: selection.regions,
                unreadable_regions: &unreadable_regions,
            })?;
            return Err(err);
        }
    };
    let mut report = report;
    // H-60/Q24: after a second SIGINT the main thread only finishes the
    // report and cleanup. Optional post-passes would delay that exit. This
    // sample only gates those passes; the exit status re-reads the latch after
    // the report is written (D-123).
    let forced = interrupt.forced();
    if args.free_stream && !forced {
        apply_free_stream_pass(
            &mut report,
            FreeStreamRunSpec {
                physical: source,
                volumes: &selection.volumes,
                opts: &opts,
                ctx: &ctx,
                mode: args.mode,
                out_dir: &args.output,
            },
            interrupt.clone(),
        )?;
    }
    if args.metadata && !forced {
        apply_metadata_pass(
            &mut report,
            source,
            &selection.volumes,
            &opts,
            &args.output,
            &image.unreadable_regions,
            args.on_read_error,
        )?;
        refresh_metadata_regions(&mut report, &image.unreadable_regions, &mut warnings);
    }
    finish_scan_report(
        report,
        &args,
        selection.volume_rows,
        selection.regions,
        warnings,
        &interrupt,
    )
}

#[cfg(test)]
mod exit_code_tests {
    use super::*;

    #[test]
    fn exit_status_follows_the_documented_precedence() {
        let quiet = scan::Interrupt::new();
        assert_eq!(scan_exit_code(false, false, &quiet), 0);
        assert_eq!(scan_exit_code(false, true, &quiet), 3);
        assert_eq!(
            scan_exit_code(true, true, &quiet),
            4,
            "SIGINT beats the generic incomplete exit (H-28)"
        );
        let forced = scan::Interrupt::new();
        forced.request();
        forced.request();
        for (interrupted, incomplete) in
            [(false, false), (false, true), (true, false), (true, true)]
        {
            assert_eq!(
                scan_exit_code(interrupted, incomplete, &forced),
                130,
                "a second signal wins ({interrupted}, {incomplete})"
            );
        }
    }

    /// L8/D-125: a stop that ends the open phase answers with the stop's own
    /// status and says that nothing was scanned.
    #[test]
    fn a_stop_while_opening_exits_with_the_status_of_the_stop() {
        let timed_out = scan::Interrupt::new();
        let (code, message) = open_stopped_outcome(&timed_out, 7);
        assert_eq!(code, 3);
        assert!(message.contains("--time-budget of 7 s"), "{message}");
        assert!(message.contains("no report"), "{message}");

        let once = scan::Interrupt::new();
        once.request();
        let (code, message) = open_stopped_outcome(&once, 7);
        assert_eq!(code, 4, "one SIGINT while opening: {message}");
        assert!(message.contains("while opening"), "{message}");

        let twice = scan::Interrupt::new();
        twice.request();
        twice.request();
        assert_eq!(open_stopped_outcome(&twice, 0).0, 130);
    }

    /// D-123: `scan()` samples `forced()` once to decide whether to skip the
    /// optional passes. A second signal that arrives after that sample (during
    /// `--free-stream`, `--metadata` or the report write) must still decide
    /// the exit status; the old code carried the early sample to the end.
    #[test]
    fn a_second_signal_after_the_post_scan_sample_still_decides_the_exit() {
        let interrupt = scan::Interrupt::new();
        interrupt.request();
        let sampled_before_the_passes = interrupt.forced();
        interrupt.request();
        assert!(!sampled_before_the_passes);
        assert_eq!(scan_exit_code(true, false, &interrupt), 130);
    }
}

/// D-153: one `--metadata-history` source.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
enum HistoryArg {
    /// Old `$MFT` record images in `$LogFile`.
    Logfile,
    /// Deletions named in `$UsnJrnl` (names and counts only).
    Usn,
    /// The `$MFT` of Volume Shadow Copy snapshots.
    Vss,
    /// Every source.
    All,
}

fn history_sources(args: &[HistoryArg]) -> HistorySources {
    let mut sources = HistorySources::NONE;
    for arg in args {
        match arg {
            HistoryArg::Logfile => sources.logfile = true,
            HistoryArg::Usn => sources.usn = true,
            HistoryArg::Vss => sources.vss = true,
            HistoryArg::All => sources = HistorySources::ALL,
        }
    }
    sources
}

#[cfg(test)]
mod display_flag_tests {
    use super::*;
    use std::ffi::OsString;

    fn args(list: &[&str]) -> Vec<OsString> {
        list.iter().map(OsString::from).collect()
    }

    fn parse(list: &[&str]) -> Cli {
        match Cli::try_parse_from(list) {
            Ok(cli) => cli,
            Err(err) => panic!("{list:?} did not parse: {err}"),
        }
    }

    /// Catches duplicate ids, conflicting short flags and other mistakes in the
    /// clap definition (including the hand-made `-h` / `-V`) at test time
    /// instead of when a user first runs the binary.
    #[test]
    fn the_clap_definition_is_consistent() {
        Cli::command().debug_assert();
    }

    #[test]
    fn the_default_scan_types_cover_every_registered_format() {
        let cli = parse(&["lazare", "scan", "image.img", "-o", "out"]);
        let Command::Scan(args) = cli.command else {
            panic!("expected the scan subcommand");
        };
        let mut got = args.types;
        got.sort_by_key(|kind| kind.label());
        let mut want = FileType::all().to_vec();
        want.sort_by_key(|kind| kind.label());
        assert_eq!(got, want);
    }

    #[test]
    fn the_color_choice_is_read_from_the_raw_arguments() {
        use clap::ColorChoice::{Always, Auto, Never};
        assert_eq!(clap_color_choice(&args(&["lazare", "scan"])), Auto);
        assert_eq!(
            clap_color_choice(&args(&["lazare", "--color", "always", "scan"])),
            Always
        );
        assert_eq!(
            clap_color_choice(&args(&["lazare", "scan", "--color=never"])),
            Never
        );
        assert_eq!(
            clap_color_choice(&args(&["lazare", "--color", "always", "--color", "auto"])),
            Auto,
            "the last --color wins"
        );
        assert_eq!(
            clap_color_choice(&args(&["lazare", "--color", "always", "--no-color"])),
            Never,
            "--no-color wins over --color"
        );
        assert_eq!(
            clap_color_choice(&args(&["lazare", "scan", "--", "--color", "always"])),
            Auto,
            "arguments after -- are not options"
        );
        assert_eq!(
            clap_color_choice(&args(&["lazare", "--color", "sometimes"])),
            Auto,
            "a bad value is left for clap to report"
        );
    }

    #[test]
    fn verbosity_comes_from_the_flags() {
        let base = ["lazare", "scan", "disk.img", "-o", "out"];
        let with = |extra: &[&str]| {
            let mut list = base.to_vec();
            list.extend_from_slice(extra);
            ui_config(&parse(&list)).verbosity
        };
        assert_eq!(with(&[]), ui::Verbosity::Normal);
        assert_eq!(with(&["-q"]), ui::Verbosity::Quiet);
        assert_eq!(with(&["-v"]), ui::Verbosity::Verbose);
        assert_eq!(with(&["-vv"]), ui::Verbosity::Debug);
        assert_eq!(with(&["--debug"]), ui::Verbosity::Debug);
        assert!(Cli::try_parse_from(["lazare", "scan", "d", "-o", "o", "-q", "-v"]).is_err());
    }

    #[test]
    fn display_flags_are_accepted_before_and_after_the_subcommand() {
        let before = parse(&["lazare", "--no-color", "--color", "never", "signatures"]);
        assert!(before.display.no_color);
        let after = parse(&["lazare", "info", "disk.img", "--color", "always", "--debug"]);
        assert_eq!(after.display.color, ui::ColorMode::Always);
        assert!(after.display.debug);
    }

    #[test]
    fn info_image_and_scan_show_the_banner_and_take_no_banner() {
        let info = ui_config(&parse(&["lazare", "info", "disk.img"]));
        assert!(!info.no_banner, "info shows the banner like scan");
        assert!(
            !info.json,
            "info --json prints its own document, not NDJSON"
        );
        let info = ui_config(&parse(&["lazare", "info", "disk.img", "--no-banner"]));
        assert!(info.no_banner);
        let scan = ui_config(&parse(&[
            "lazare",
            "scan",
            "disk.img",
            "-o",
            "out",
            "--json",
            "--no-banner",
            "--log-file",
            "run.log",
        ]));
        assert!(scan.json && scan.no_banner);
        assert_eq!(scan.log_file, Some(PathBuf::from("run.log")));
        let image = ui_config(&parse(&["lazare", "image", "disk.img", "-o", "disk.raw"]));
        assert!(!image.no_banner, "image shows the banner like scan");
        assert!(
            !image.json,
            "image --json prints the map, not NDJSON findings"
        );
        let image = ui_config(&parse(&[
            "lazare",
            "image",
            "disk.img",
            "-o",
            "disk.raw",
            "--no-banner",
        ]));
        assert!(image.no_banner);
        let signatures = ui_config(&parse(&["lazare", "signatures"]));
        assert!(signatures.no_banner, "the signature list stays plain");
    }
}
