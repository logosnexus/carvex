#![deny(clippy::indexing_slicing, clippy::unwrap_used, clippy::expect_used)]
//! `carvex image`: copy a source to one raw file and say what could not be
//! read (D-132). The copy itself lives in [`crate::imaging`]; this module
//! parses the options, opens the source and reports.

use crate::imaging::{self, ImageMap, ImageOutcome, ImageSpec};
use crate::io::{
    open_image_with_read_retries, ContainerLimits, InputFormat, OnReadError, OpenOptions,
    VhdSectorBitmap, DEFAULT_MAX_CONTAINER_SECTIONS,
};
use crate::scan::{self, Interrupt};
use crate::ui;
use crate::util::{human_size, parse_size};
use anyhow::{Context, Result};
use clap::{Parser, ValueEnum};
use std::path::PathBuf;

/// What `carvex image` does with a range the source cannot return.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub(super) enum ReadErrorPolicy {
    /// Write zeroes for the range, record it, and keep going.
    ZeroFill,
    /// Stop at the first unreadable range and publish nothing.
    Abort,
}

#[derive(Parser)]
#[command(
    override_usage = "carvex image <SOURCE> -o <FILE> [OPTIONS]",
    disable_help_flag = true,
    after_help = "NOTE: this is one pass with a sector retry, not a data-recovery tool. A range \
that stays unreadable is written as zeroes and listed in the map; for a failing disk use a \
dedicated imager (for example ddrescue) first.\n\n\
Exit status: 0 complete, 3 complete but some ranges were unreadable, 4 interrupted (nothing \
written), 130 after a second interrupt (a third ends the process at once and can leave a \
*.tmp* file), 1 error.\n\n\
Examples:\n  \
carvex image /dev/sdb -o disk.raw --map disk.map.json\n  \
carvex image evidence.E01 -o evidence.raw --sparse"
)]
pub(super) struct ImageArgs {
    /// Disk, device or image to copy (`-` reads stdin; never modified)
    #[arg(help_heading = "Input", display_order = 100)]
    source: PathBuf,
    /// Image container: auto, raw, split, e01, vhd, vmdk or stdin
    #[arg(help_heading = "Input", display_order = 110, long, value_enum, default_value_t = InputFormat::Auto)]
    input_format: InputFormat,
    /// Allow VMDK extents outside the descriptor directory (unsafe)
    #[arg(help_heading = "Input", display_order = 120, long)]
    allow_external_extents: bool,
    /// What to do when a byte range cannot be read: zero-fill or abort
    #[arg(help_heading = "Input", display_order = 130, long, value_enum, default_value_t = ReadErrorPolicy::ZeroFill)]
    on_read_error: ReadErrorPolicy,
    /// Maximum bytes spooled from stdin (0 = unlimited)
    #[arg(help_heading = "Input", display_order = 140, long, value_parser = parse_size, default_value = "0")]
    max_stdin_bytes: u64,
    /// Dynamic VHD sector bitmap: ignore (default) or honour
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
    /// Raw image to write (never replaced without --force)
    #[arg(
        help_heading = "Output",
        display_order = 300,
        short = 'o',
        long,
        value_name = "FILE"
    )]
    output: PathBuf,
    /// Write the SHA-256 and the unreadable ranges to this JSON file
    #[arg(
        help_heading = "Output",
        display_order = 310,
        long,
        value_name = "FILE"
    )]
    map: Option<PathBuf>,
    /// Replace an existing image or map
    #[arg(help_heading = "Output", display_order = 320, long)]
    force: bool,
    /// Leave holes for all-zero blocks (the SHA-256 is still of the full image)
    #[arg(help_heading = "Output", display_order = 330, long)]
    sparse: bool,
    /// Bytes read per request, 4K to 256M (default: 1M)
    #[arg(help_heading = "Output", display_order = 340, long, value_parser = parse_chunk_size, default_value = "1M")]
    chunk_size: usize,
    /// Extra attempts for a sector that fails to read (not used for E01)
    #[arg(
        help_heading = "Output",
        display_order = 350,
        long,
        value_parser = clap::value_parser!(u32).range(0..=16),
        default_value_t = imaging::DEFAULT_RETRIES
    )]
    retries: u32,
    /// Print the map as JSON on stdout
    #[arg(help_heading = "Output", display_order = 360, long)]
    json: bool,
}

fn parse_chunk_size(text: &str) -> Result<usize, String> {
    let bytes = parse_size(text)?;
    usize::try_from(bytes)
        .ok()
        .filter(|n| (imaging::MIN_CHUNK..=imaging::MAX_CHUNK).contains(n))
        .ok_or_else(|| {
            format!(
                "must be between {} and {}",
                human_size(imaging::MIN_CHUNK as u64),
                human_size(imaging::MAX_CHUNK as u64)
            )
        })
}

/// Exit status of an interrupted copy: 130 after a second signal, else 4.
fn interrupted_status(interrupt: &Interrupt) -> i32 {
    if interrupt.forced() {
        130
    } else {
        4
    }
}

/// Run `carvex image`.
pub(super) fn image(args: ImageArgs) -> Result<i32> {
    let interrupt = scan::install_interrupt_handler()?;
    if let Some(map) = &args.map {
        imaging::check_map_path(map, args.force)?;
    }
    let Some(source) = open_source(&args, &interrupt)? else {
        ui::warn(format_args!(
            "interrupted while opening the source; nothing was written"
        ));
        return Ok(interrupted_status(&interrupt));
    };
    for notice in &source.warnings {
        ui::warn(format_args!("warning[{}]: {}", notice.code, notice.message));
    }
    let backing: Vec<PathBuf> = source
        .identity
        .as_ref()
        .map(|identity| identity.files().iter().map(|f| f.path.clone()).collect())
        .unwrap_or_default();
    imaging::refuse_same_file(&backing, &args.output, "source")?;
    if let Some(map) = &args.map {
        imaging::refuse_same_file(&backing, map, "source")?;
        imaging::refuse_same_file(std::slice::from_ref(&args.output), map, "image")?;
    }
    ui::info(format_args!(
        "Imaging {} ({}, {}) to {}",
        args.source.display(),
        source.format.as_str(),
        human_size(source.len),
        args.output.display()
    ));

    let outcome = copy_with_status(&args, &source, &interrupt)?;
    if outcome.interrupted {
        ui::warn(format_args!(
            "interrupted; no image was written (a partial copy is never published)"
        ));
        return Ok(interrupted_status(&interrupt));
    }
    report(&args, source.format.as_str(), source.len, &outcome)
}

/// Open the source; `None` means a stop request ended the open.
fn open_source(args: &ImageArgs, interrupt: &Interrupt) -> Result<Option<crate::io::OpenedImage>> {
    let stop = interrupt.clone();
    let options = OpenOptions {
        allow_external_extents: args.allow_external_extents,
        on_read_error: match args.on_read_error {
            ReadErrorPolicy::ZeroFill => OnReadError::ZeroFill,
            ReadErrorPolicy::Abort => OnReadError::Abort,
        },
        max_stdin_bytes: args.max_stdin_bytes,
        spool_dir: args.spool_dir.clone(),
        vhd_sector_bitmap: args.vhd_sector_bitmap,
        container: ContainerLimits {
            max_sections: args.max_container_sections,
            max_bytes: args.max_memory,
            stop: Some(Box::new(move || stop.requested())),
        },
    };
    match open_image_with_read_retries(&args.source, args.input_format, &options, args.retries) {
        Ok(image) => Ok(Some(image)),
        Err(error) if error.downcast_ref::<crate::image::OpenStopped>().is_some() => Ok(None),
        Err(error) => Err(error),
    }
}

fn copy_with_status(
    args: &ImageArgs,
    source: &crate::io::OpenedImage,
    interrupt: &Interrupt,
) -> Result<ImageOutcome> {
    let status = ui::status(ui::PhaseSpec {
        label: "Imaging",
        unit: ui::Unit::Bytes,
        total: source.len,
        hits_label: Some("bad sectors"),
    });
    let progress = |done: u64, unreadable: u64| {
        status.update_status(done, unreadable.div_ceil(512));
    };
    imaging::image_to_file(&ImageSpec {
        source: source.source.as_ref(),
        regions: &source.unreadable_regions,
        len: source.len,
        output: &args.output,
        force: args.force,
        sparse: args.sparse,
        chunk_size: args.chunk_size,
        max_regions: imaging::MAX_REGIONS,
        interrupt: Some(interrupt),
        progress: Some(&progress),
    })
}

/// Write the map, print the summary, and choose the exit status.
fn report(args: &ImageArgs, format: &str, len: u64, outcome: &ImageOutcome) -> Result<i32> {
    let unreadable_bytes = outcome.unreadable_bytes();
    let complete = outcome.unreadable.is_empty();
    let source = args.source.display().to_string();
    let output = args.output.display().to_string();
    let map = ImageMap {
        format: imaging::MAP_FORMAT,
        version: imaging::MAP_VERSION,
        tool: format!("carvex {}", env!("CARGO_PKG_VERSION")),
        source: &source,
        source_format: format,
        size: len,
        output: &output,
        sparse: args.sparse,
        sha256: &outcome.sha256,
        complete,
        unreadable_bytes,
        unreadable_regions: &outcome.unreadable,
        chunk_size: args.chunk_size,
        retries: args.retries,
        elapsed_secs: outcome.elapsed.as_secs_f64(),
    };
    let written = args
        .map
        .as_deref()
        .map(|path| imaging::write_map(path, &map))
        .transpose();
    summarize(args, &map, outcome);
    if let Err(error) = written {
        return Err(error).context(format!(
            "the image was written ({}), but its map was not",
            args.output.display()
        ));
    }
    if args.json {
        ui::out_line(format_args!("{}", serde_json::to_string_pretty(&map)?));
    }
    Ok(if complete { 0 } else { 3 })
}

fn summarize(args: &ImageArgs, map: &ImageMap<'_>, outcome: &ImageOutcome) {
    let secs = outcome.elapsed.as_secs_f64();
    let rate = human_size(bytes_per_second(map.size, outcome.elapsed));
    let mut rows = vec![
        ("Image".to_string(), args.output.display().to_string()),
        (
            "Size".to_string(),
            format!("{} ({} bytes)", human_size(map.size), map.size),
        ),
        ("SHA-256".to_string(), outcome.sha256.clone()),
        ("Elapsed".to_string(), format!("{secs:.1} s ({rate}/s)")),
    ];
    if let Some(path) = &args.map {
        rows.push(("Map".to_string(), path.display().to_string()));
    }
    if map.complete {
        rows.push(("Unreadable".to_string(), "none".to_string()));
    } else {
        rows.push((
            "Unreadable".to_string(),
            format!(
                "{} range(s), {} written as zeroes",
                outcome.unreadable.len(),
                human_size(map.unreadable_bytes)
            ),
        ));
    }
    ui::footer(rows);
    if !map.complete {
        ui::warn(format_args!(
            "warning[IMAGE_UNREADABLE_RANGES]: {} range(s) could not be read and are zeroes in \
             the image{}",
            outcome.unreadable.len(),
            if args.map.is_some() {
                " (listed in the map)"
            } else {
                "; add --map FILE to list them"
            }
        ));
    }
}

/// Whole bytes per second over `elapsed`, saturating, in integer arithmetic.
fn bytes_per_second(bytes: u64, elapsed: std::time::Duration) -> u64 {
    let millis = elapsed.as_millis().max(1);
    u64::try_from(u128::from(bytes) * 1000 / millis).unwrap_or(u64::MAX)
}
