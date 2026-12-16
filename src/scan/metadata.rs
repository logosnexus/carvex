//! Optional deleted-metadata pass: files recovered from filesystem metadata.

use super::*;

/// Counters for the optional deleted-metadata pass.
#[derive(Debug, Default, Clone, Copy)]
pub struct MetadataPassStats {
    /// Metadata candidates examined.
    pub candidates: usize,
    /// New rows written by the pass.
    pub added: usize,
    /// Existing rows annotated with additive metadata fields.
    pub attached: usize,
    /// Candidates suppressed because their content hash was already known.
    pub duplicates: usize,
    /// Candidates that could not be parsed or validated.
    pub parse_failed: usize,
    /// Candidates using unsupported metadata features.
    pub unsupported: usize,
    /// True when the pass stopped at its time limit.
    pub time_limited: bool,
    /// True when the total materialisation budget stopped the pass.
    pub memory_limited: bool,
    /// True when the candidate budget stopped the pass.
    pub candidate_limited: bool,
    /// True when `--max-output` stopped the pass.
    pub output_limited: bool,
    /// H-35: NTFS `$MFT` records examined.
    pub mft_scanned: usize,
    /// H-35: NTFS records skipped by a read error or fixup mismatch.
    pub mft_skipped: usize,
    /// H-35: NTFS records beyond the `$MFT` scan bound.
    pub mft_unscanned: u64,
}

/// One metadata result, either a new row or additive fields for an existing one.
#[derive(Debug, Clone)]
pub struct MetadataResult {
    /// The reconstructed file row (new or additive only).
    pub file: CarvedFile,
    /// Index of an existing row to annotate, or `None` for a new row.
    pub attach_to: Option<usize>,
}

/// Bundled inputs for [`run_metadata_pass`].
///
/// The pass has grown beyond a readable argument list; grouping the inputs
/// also keeps the output-budget baseline together with the write path.
pub struct MetadataPassSpec<'a> {
    /// Physical image source, shared with the normal scan.
    pub source: &'a dyn ImageSource,
    /// Volumes selected for this run.
    pub volumes: &'a [FsInfo],
    /// Rows produced by the normal and free-stream passes.
    pub existing: &'a [CarvedFile],
    /// Effective scan options (all CLI filters apply here too).
    pub opts: &'a ScanOptions,
    /// Directory for newly written metadata rows.
    pub out_dir: &'a Path,
    /// First sequence number for newly written rows.
    pub start_seq: u64,
    /// Hashes already present in the report, updated in place.
    pub known: &'a mut HashSet<String>,
    /// Bytes already written by earlier passes, charged to `--max-output`.
    pub initial_output_bytes: u64,
    /// Metadata read policy and unreadable-region log (H-43).
    pub reads: MetadataReads<'a>,
}

fn metadata_limits(opts: &ScanOptions) -> MetadataLimits {
    let mut limits = DEFAULT_METADATA_LIMITS;
    // `0` is the existing CLI spelling of "unlimited" for memory/output;
    // candidate limits use the scan-wide effective default.
    let memory = if opts.max_memory == 0 {
        u64::MAX
    } else {
        opts.max_memory
    };
    let output = effective_max_output(opts);
    limits.min_size = opts.min_size.max(limits.min_size);
    limits.max_memory = memory;
    limits.max_total_bytes = memory;
    limits.max_output_bytes = output;
    limits.max_candidates = effective_max_candidates(opts);
    limits.max_entries = limits
        .max_entries
        .min(usize::try_from(limits.max_candidates).unwrap_or(usize::MAX));
    limits.max_bytes = limits.max_bytes.min(memory).min(output);
    limits.max_data_bytes = limits.max_data_bytes.min(memory).min(output);
    limits.max_work_bytes = limits.max_work_bytes.min(memory);
    limits.max_mft_scan_bytes = limits.max_mft_scan_bytes.min(memory);
    limits.max_size = limits.max_size.min(memory).min(opts.max_size);
    limits.time_budget = opts.time_budget;
    limits
}

fn metadata_cluster(offset: u64, volume: &FsInfo) -> Option<u64> {
    let rel = offset.checked_sub(volume.data_start)?;
    if volume.cluster_size == 0 || rel % volume.cluster_size != 0 {
        return None;
    }
    let index = rel / volume.cluster_size;
    Some(match volume.kind {
        crate::fs::FsKind::Ntfs => index,
        _ => index.saturating_add(2),
    })
}

fn metadata_checks(entry: &fsx::DeletedEntry) -> Vec<ValidationCheck> {
    let mut checks = Vec::new();
    checks.push(ValidationCheck::new(
        "metadata_source",
        Some(true),
        entry.metadata_source,
    ));
    match entry.metadata_source {
        _ if entry.is_fat_source() => {
            if entry.lfn_recovered || entry.lfn_checksum_mismatch {
                checks.push(ValidationCheck::new(
                    "lfn_checksum",
                    Some(!entry.lfn_checksum_mismatch),
                    if entry.lfn_checksum_mismatch {
                        "LFN checksum did not bind to the recovered 8.3 name; the long name was dropped"
                    } else {
                        "LFN checksum bound to the original 8.3 name"
                    },
                ));
            }
        }
        crate::fs::exfat::METADATA_SOURCE => {
            let mismatch = entry
                .notes
                .iter()
                .any(|n| n == "entry_set_checksum_mismatch");
            checks.push(ValidationCheck::new(
                "entry_set",
                Some(!mismatch),
                if mismatch {
                    "exFAT entry-set checksum does not match the deleted entries"
                } else {
                    "exFAT entry-set checksum matches the deleted entries"
                },
            ));
        }
        _ => {
            checks.push(ValidationCheck::new(
                "fixup",
                Some(true),
                "update-sequence fixups applied; mismatching records skipped",
            ));
            checks.push(ValidationCheck::new(
                "runlist_bounds",
                Some(!entry.notes.iter().any(|n| n == "runlist_out_of_bounds")),
                "runlist cluster bounds checked",
            ));
        }
    }
    if entry.is_fat_source()
        || entry.metadata_source == "ntfs_deleted_mft"
        || entry.metadata_source == crate::fs::exfat::METADATA_SOURCE
    {
        if entry.allocation_unknown {
            checks.push(ValidationCheck::new(
                "overwritten_clusters",
                None,
                "allocation state could not be read; overwrite state is unknown",
            ));
        } else {
            checks.push(ValidationCheck::new(
                "overwritten_clusters",
                Some(entry.overwritten_clusters == 0),
                format!(
                    "{} cluster(s)/run(s) marked allocated after deletion",
                    entry.overwritten_clusters
                ),
            ));
        }
    }
    checks
}

fn materialize_metadata(
    source: &dyn ImageSource,
    entry: &fsx::DeletedEntry,
    limits: &MetadataLimits,
    budget: u64,
) -> (Vec<u8>, Vec<Fragment>, bool, bool) {
    let mut data = Vec::new();
    let mut fragments = Vec::new();
    let mut read_failed = false;
    let mut budget_limited = false;
    let mut remaining = budget;
    for piece in &entry.pieces {
        let allowed = piece.length.min(limits.max_bytes).min(remaining);
        if piece.length > allowed {
            budget_limited = true;
        }
        let length = usize::try_from(allowed).unwrap_or(usize::MAX);
        if length == 0 {
            continue;
        }
        let added = match piece.kind {
            MetadataPieceKind::Physical => {
                let Some(offset) = piece.physical_start else {
                    read_failed = true;
                    continue;
                };
                let mut buf = vec![0u8; length];
                if read_exact_at(source, &mut buf, offset).is_err() {
                    read_failed = true;
                }
                let added = buf.len();
                fragments.push(Fragment {
                    offset,
                    len: added as u64,
                });
                data.extend_from_slice(&buf);
                added
            }
            MetadataPieceKind::Sparse => {
                let end = data.len().saturating_add(length);
                data.resize(end, 0);
                length
            }
            MetadataPieceKind::Resident => {
                if let Some(bytes) = &piece.resident_bytes {
                    let added = bytes.len().min(length);
                    if let Some(prefix) = bytes.get(..added) {
                        data.extend_from_slice(prefix);
                    }
                    added
                } else {
                    read_failed = true;
                    continue;
                }
            }
        };
        remaining = remaining.saturating_sub(added as u64);
    }
    (data, fragments, read_failed, budget_limited)
}

struct MetadataPassCtx<'a> {
    source: &'a dyn ImageSource,
    existing: &'a [CarvedFile],
    volumes: &'a [FsInfo],
    opts: &'a ScanOptions,
    out_dir: &'a Path,
    limits: &'a MetadataLimits,
    vlimits: ValidationLimits,
    deadline: Option<Instant>,
    reads: MetadataReads<'a>,
}

struct MetadataPassState<'a> {
    stats: &'a mut MetadataPassStats,
    warnings: &'a mut Vec<Warning>,
    files: &'a mut Vec<MetadataResult>,
    seq: &'a mut u64,
    written: &'a mut u64,
    materialized: &'a mut u64,
    known: &'a mut HashSet<String>,
}

fn take_metadata_pass(
    state: &mut MetadataPassState<'_>,
) -> (Vec<MetadataResult>, MetadataPassStats, Vec<Warning>) {
    (
        std::mem::take(state.files),
        std::mem::take(state.stats),
        std::mem::take(state.warnings),
    )
}

fn metadata_deadline_reached(ctx: &MetadataPassCtx<'_>) -> bool {
    ctx.deadline
        .is_some_and(|deadline| Instant::now() >= deadline)
}

fn deleted_entries_for_volume(
    ctx: &MetadataPassCtx<'_>,
    volume: &FsInfo,
    state: &mut MetadataPassState<'_>,
) -> Option<Vec<fsx::DeletedEntry>> {
    let max_len = ctx
        .source
        .len()
        .saturating_sub(volume.offset)
        .min(volume.length);
    let volume_ctx = VolumeCtx {
        source: ctx.source,
        offset: volume.offset,
        max_len,
        partition_index: volume.partition_index,
        partition_type: volume.partition_type.clone(),
        reads: ctx.reads,
        fat: volume.fat_cache.as_deref(),
    };
    match catch_unwind(AssertUnwindSafe(|| {
        fsx::deleted_entries_for(&volume_ctx, volume, ctx.limits)
    })) {
        Ok(Ok(deleted)) => {
            state.stats.mft_scanned = state
                .stats
                .mft_scanned
                .saturating_add(deleted.scan.mft_scanned);
            if deleted.scan.mft_skipped > 0 {
                state.stats.mft_skipped = state
                    .stats
                    .mft_skipped
                    .saturating_add(deleted.scan.mft_skipped);
                state.warnings.push(Warning::new(
                    "METADATA_MFT_SKIPPED",
                    format!(
                        "NTFS $MFT record scan skipped {} damaged record(s) with a fixup or read error",
                        deleted.scan.mft_skipped
                    ),
                ));
            }
            if deleted.scan.mft_unscanned > 0 {
                state.stats.mft_unscanned = state
                    .stats
                    .mft_unscanned
                    .saturating_add(deleted.scan.mft_unscanned);
                state.warnings.push(Warning::new(
                    "METADATA_MFT_LIMIT",
                    format!(
                        "NTFS $MFT record scan examined {} record(s) and left {} unscanned at the byte budget",
                        deleted.scan.mft_scanned, deleted.scan.mft_unscanned
                    ),
                ));
            }
            Some(deleted.entries)
        }
        Ok(Err(_)) => {
            state.stats.parse_failed = state.stats.parse_failed.saturating_add(1);
            None
        }
        Err(_) => {
            state.stats.parse_failed = state.stats.parse_failed.saturating_add(1);
            state.warnings.push(Warning::new(
                "METADATA_PARSE_FAILED",
                "deleted-metadata parser panic was contained for one volume",
            ));
            None
        }
    }
}

fn metadata_analysis_for_entry(
    ctx: &MetadataPassCtx<'_>,
    state: &mut MetadataPassState<'_>,
    entry: &fsx::DeletedEntry,
    data: &[u8],
) -> Option<(FileType, Analysis)> {
    if data.len() < ctx.limits.min_size as usize {
        state.stats.parse_failed = state.stats.parse_failed.saturating_add(1);
        return None;
    }
    let matching: Vec<FileType> = FileType::all()
        .into_iter()
        .filter(|kind| kind.matches_head(data))
        .collect();
    if matching.is_empty() {
        state.stats.parse_failed = state.stats.parse_failed.saturating_add(1);
        return None;
    }
    // The OOXML types and ZIP share one header (D-137, D-142): try each selected type and
    // keep the first one its analyzer accepts. Every other header names one
    // type, so the legacy path is a single attempt as before.
    let selected: Vec<FileType> = matching
        .into_iter()
        .filter(|kind| ctx.opts.types.contains(kind))
        .collect();
    if selected.is_empty() {
        return None;
    }
    // A deleted-entry size is authoritative: the reconstructed buffer is exact,
    // so footer parsers must not ask for trailing bytes.
    let found = selected.into_iter().find_map(|kind| {
        match analyze_with_limits(kind, data, true, ctx.opts.pdf_eof, ctx.vlimits) {
            Need::Analyzed(analysis) => Some((kind, analysis)),
            Need::More | Need::Reject(_) | Need::WorkLimit => None,
        }
    });
    let Some((kind, analysis)) = found else {
        state.stats.parse_failed = state.stats.parse_failed.saturating_add(1);
        return None;
    };
    let prefix = analysis.end.min(data.len());
    if !analysis.complete && prefix as u64 > ctx.opts.max_truncated_size {
        state.stats.parse_failed = state.stats.parse_failed.saturating_add(1);
        state.warnings.push(Warning::for_candidate(
            "TRUNCATED_TOO_LARGE",
            format!(
                "deleted metadata at byte {} is {prefix} byte(s), exceeding --max-truncated-size {}",
                entry.record_offset.unwrap_or(0),
                ctx.opts.max_truncated_size
            ),
            kind,
            entry.record_offset.unwrap_or(0),
            prefix as u64,
        ));
        return None;
    }
    if analysis.score < ctx.opts.min_score || (ctx.opts.complete_only && !analysis.complete) {
        return None;
    }
    Some((kind, analysis))
}

fn metadata_labels(
    entry: &fsx::DeletedEntry,
    detail: &ValidationDetail,
    analysis: &Analysis,
    read_failed: bool,
    budget_limited: bool,
) -> (Validation, Status, Validity, String, Vec<String>) {
    let downgrade = entry.unsupported
        || entry.overwritten_clusters > 0
        || entry.allocation_unknown
        || entry.lfn_checksum_mismatch
        || read_failed
        || budget_limited
        || entry.has_nonphysical_pieces()
        || entry.notes.iter().any(|n| {
            matches!(
                n.as_str(),
                "uninitialized_tail" | "truncated_by_volume" | "runlist_short"
            )
        });
    let (mut validation, mut status, mut validity) = (
        detail.validation,
        analysis.status(false),
        Validity::from_legacy(detail.validation, analysis.status(false)),
    );
    if validation == Validation::Decoded {
        validation = Validation::Structure;
    }
    if validity == Validity::Verified {
        validity = Validity::Structural;
    }
    let reason = if downgrade {
        validation = Validation::Partial;
        status = Status::Truncated;
        validity = Validity::Partial;
        if entry.unsupported {
            "unsupported"
        } else if entry.overwritten_clusters > 0 {
            "overwritten_clusters"
        } else if entry.allocation_unknown {
            "allocation_state_unknown"
        } else if read_failed {
            "metadata_read_failed"
        } else {
            "metadata_validation_incomplete"
        }
        .to_string()
    } else {
        validity_reason_code_raw(validation, status, validity, &detail.checks)
    };

    let mut notes = entry.notes.clone();
    notes.extend(detail.notes.iter().cloned());
    if budget_limited {
        notes.push("truncated_by_limits".to_string());
    }
    if downgrade && !notes.iter().any(|n| n == "metadata_downgraded") {
        notes.push("metadata_downgraded".to_string());
    }
    (validation, status, validity, reason, notes)
}

fn metadata_seq_path(
    ctx: &MetadataPassCtx<'_>,
    state: &mut MetadataPassState<'_>,
    data: &[u8],
    attach_to: Option<usize>,
    kind: FileType,
    physical: u64,
) -> Result<(u64, String)> {
    match attach_to {
        Some(index) => Ok((
            ctx.existing.get(index).map_or(*state.seq, |row| row.seq),
            ctx.existing
                .get(index)
                .map_or_else(String::new, |row| row.path.clone()),
        )),
        None => {
            let filename = format!(
                "{:05}_{}_{:016x}.{}",
                *state.seq,
                kind.ext(),
                physical,
                kind.ext()
            );
            // D-143 (LZ-05): the same private temporary file and rename as
            // every other carved result, so a planted symlink or a crash
            // never leaves a half-written or redirected metadata file.
            write_file_atomic(&ctx.out_dir.join(&filename), data, ctx.opts.sync).with_context(
                || {
                    format!(
                        "cannot write metadata result '{filename}' to '{}'",
                        ctx.out_dir.display()
                    )
                },
            )?;
            Ok((*state.seq, filename))
        }
    }
}

struct MetadataRowSpec<'a> {
    entry: &'a fsx::DeletedEntry,
    volume: &'a FsInfo,
    kind: FileType,
    analysis: &'a Analysis,
    detail: &'a ValidationDetail,
    data_len: u64,
    hash: String,
    fragments: Vec<Fragment>,
    physical: u64,
    size: u64,
    row_seq: u64,
    path: String,
    validation: Validation,
    status: Status,
    validity: Validity,
    reason: String,
    notes: Vec<String>,
    contiguous_assumed: bool,
}

fn metadata_carved_file(spec: &MetadataRowSpec<'_>, ctx: &MetadataPassCtx<'_>) -> CarvedFile {
    CarvedFile {
        seq: spec.row_seq,
        file_type: spec.kind,
        offset: spec.physical,
        size: spec.size,
        carved_size: spec.data_len,
        sha256: spec.hash.clone(),
        status: spec.status,
        score: spec.analysis.score,
        width: spec.analysis.width,
        height: spec.analysis.height,
        repaired: false,
        path: spec.path.clone(),
        notes: spec.notes.clone(),
        validation: spec.validation,
        validity: spec.validity,
        validity_reason: spec.reason.clone(),
        tail_trimmed_bytes: 0,
        aligned: aligned(spec.physical, ctx.opts.align, ctx.volumes),
        nested_in: None,
        sha256_output: None,
        repair_validated: false,
        recovered_rows: None,
        total_rows: None,
        recovered_fraction: None,
        validated_bytes: spec.detail.validated_bytes,
        lba: spec.physical / u64::from(spec.volume.bytes_per_sector.max(1)),
        cluster: metadata_cluster(spec.physical, spec.volume),
        partition_index: spec.volume.partition_index,
        extent_id: 0,
        allocated: Some(false),
        source: "metadata".to_string(),
        fragments: spec.fragments.clone(),
        validation_checks: spec
            .detail
            .checks
            .iter()
            .cloned()
            .chain(metadata_checks(spec.entry))
            .collect(),
        checks: None,
        confidence: None,
        alternatives: None,
        join: None,
        join_alternatives: None,
        sha256_original: None,
        original_name: spec.entry.name.clone(),
        mtime: spec.entry.mtime.clone(),
        contiguous_assumed: spec.contiguous_assumed.then_some(true),
        overwritten_clusters: if spec.entry.allocation_unknown {
            None
        } else {
            Some(spec.entry.overwritten_clusters)
        },
        metadata_notes: Some(spec.entry.notes.clone()),
        sparse_bytes: Some(spec.entry.sparse_bytes()),
    }
}

/// Process one deleted entry. `false` means the output budget stopped the pass.
fn process_metadata_entry(
    ctx: &MetadataPassCtx<'_>,
    state: &mut MetadataPassState<'_>,
    volume: &FsInfo,
    entry: &fsx::DeletedEntry,
) -> Result<bool> {
    state.stats.candidates = state.stats.candidates.saturating_add(1);
    if entry.unsupported {
        state.stats.unsupported = state.stats.unsupported.saturating_add(1);
    }
    let budget = ctx
        .limits
        .max_total_bytes
        .saturating_sub(*state.materialized);
    let (data, fragments, read_failed, budget_limited) =
        materialize_metadata(ctx.source, entry, ctx.limits, budget);
    *state.materialized = (*state.materialized).saturating_add(data.len() as u64);
    let Some((kind, analysis)) = metadata_analysis_for_entry(ctx, state, entry, &data) else {
        return Ok(true);
    };
    let prefix = analysis.end.min(data.len());
    let checked = data.get(..prefix).unwrap_or(&data);
    let detail = validate_deep_detail(kind, checked, &analysis, ctx.vlimits);
    let hash = sha256_hex(&data);

    // Resident and sparse bytes have no stable physical start. Never annotate an
    // unrelated offset-0 carve with those fields.
    let attachable = !entry.has_nonphysical_pieces() && !fragments.is_empty();
    let physical = fragments
        .first()
        .map(|fragment| fragment.offset)
        .or(entry.record_offset)
        .unwrap_or(0);
    let size = entry.total_length().max(data.len() as u64);
    // Annotation is decided by location, not content hash: when the normal pass
    // already carved the same bytes, keep its row and add only metadata fields.
    let attach_to = attachable
        .then(|| {
            ctx.existing
                .iter()
                .position(|row| row.offset == physical && row.size == size)
        })
        .flatten();
    let duplicate = !state.known.insert(hash.clone());
    if attach_to.is_none() && duplicate {
        state.stats.duplicates = state.stats.duplicates.saturating_add(1);
        return Ok(true);
    }

    let (validation, status, validity, reason, notes) =
        metadata_labels(entry, &detail, &analysis, read_failed, budget_limited);
    // Reserve the whole write before touching the filesystem: a single write
    // must never push the run past --max-output.
    if attach_to.is_none() && ctx.limits.max_output_bytes != u64::MAX {
        let needed = (*state.written).saturating_add(data.len() as u64);
        if needed > ctx.limits.max_output_bytes {
            state.stats.output_limited = true;
            state.warnings.push(output_limit_warning(
                state.stats.candidates,
                *state.written,
                ctx.limits.max_output_bytes,
            ));
            return Ok(false);
        }
        *state.written = needed;
    }
    let (row_seq, path) = metadata_seq_path(ctx, state, &data, attach_to, kind, physical)?;
    state.files.push(MetadataResult {
        attach_to,
        file: metadata_carved_file(
            &MetadataRowSpec {
                entry,
                volume,
                kind,
                analysis: &analysis,
                detail: &detail,
                data_len: data.len() as u64,
                hash,
                fragments,
                physical,
                size,
                row_seq,
                path,
                validation,
                status,
                validity,
                reason,
                notes,
                contiguous_assumed: entry.contiguity_assumed() && attachable,
            },
            ctx,
        ),
    });
    if attach_to.is_some() {
        state.stats.attached = state.stats.attached.saturating_add(1);
    } else {
        *state.seq = (*state.seq).saturating_add(1);
        state.stats.added = state.stats.added.saturating_add(1);
    }
    Ok(true)
}

fn append_metadata_pass_warnings(state: &mut MetadataPassState<'_>, max_candidates: u64) {
    if state.stats.time_limited {
        state.warnings.push(Warning::new(
            "METADATA_TIME_LIMIT",
            "deleted-metadata pass stopped at its time limit",
        ));
    }
    if state.stats.candidate_limited {
        state.warnings.push(Warning::new(
            "METADATA_CANDIDATE_LIMIT",
            format!("deleted-metadata pass stopped at its {max_candidates} candidate limit"),
        ));
    }
    if state.stats.parse_failed > 0 {
        state.warnings.push(Warning::new(
            "METADATA_PARSE_FAILED",
            format!(
                "{} deleted metadata candidate(s) could not be parsed",
                state.stats.parse_failed
            ),
        ));
    }
    if state.stats.unsupported > 0 {
        state.warnings.push(Warning::new(
            "METADATA_UNSUPPORTED",
            format!(
                "{} deleted metadata candidate(s) used unsupported features and were not verified",
                state.stats.unsupported
            ),
        ));
    }
}

/// Recover deleted FAT, exFAT and NTFS entries and turn them into report rows.
///
/// The pass is deliberately additive: it never rewrites results from the normal
/// scan, and metadata alone never promotes a file to `verified`.
pub fn run_metadata_pass(
    spec: MetadataPassSpec<'_>,
) -> Result<(Vec<MetadataResult>, MetadataPassStats, Vec<Warning>)> {
    let MetadataPassSpec {
        source,
        volumes,
        existing,
        opts,
        out_dir,
        start_seq,
        known,
        initial_output_bytes,
        reads,
    } = spec;
    let limits = metadata_limits(opts);
    let deadline = if limits.time_budget.is_zero() {
        None
    } else {
        Instant::now().checked_add(limits.time_budget)
    };
    let mut stats = MetadataPassStats::default();
    let mut warnings = Vec::new();
    let mut files = Vec::new();
    let mut seq = start_seq;
    let mut written = initial_output_bytes;
    let mut materialized = 0u64;
    if opts.verified_only {
        warnings.push(Warning::new(
            "METADATA_VERIFIED_ONLY",
            "deleted metadata cannot establish verified validity, so no metadata rows were written",
        ));
        return Ok((files, stats, warnings));
    }

    let ctx = MetadataPassCtx {
        source,
        existing,
        volumes,
        opts,
        out_dir,
        limits: &limits,
        vlimits: ValidationLimits::new(opts.max_validator_memory),
        deadline,
        reads,
    };
    let mut state = MetadataPassState {
        stats: &mut stats,
        warnings: &mut warnings,
        files: &mut files,
        seq: &mut seq,
        written: &mut written,
        materialized: &mut materialized,
        known,
    };
    for volume in volumes {
        if metadata_deadline_reached(&ctx) {
            state.stats.time_limited = true;
            break;
        }
        let Some(entries) = deleted_entries_for_volume(&ctx, volume, &mut state) else {
            continue;
        };
        for entry in &entries {
            if metadata_deadline_reached(&ctx) {
                state.stats.time_limited = true;
                break;
            }
            if state.stats.candidates as u64 >= ctx.limits.max_candidates {
                state.stats.candidate_limited = true;
                break;
            }
            if ctx.limits.max_output_bytes != u64::MAX
                && *state.written >= ctx.limits.max_output_bytes
            {
                state.stats.output_limited = true;
                state.warnings.push(output_limit_warning(
                    state.stats.candidates,
                    *state.written,
                    ctx.limits.max_output_bytes,
                ));
                return Ok(take_metadata_pass(&mut state));
            }
            let candidate_budget = ctx
                .limits
                .max_total_bytes
                .saturating_sub(*state.materialized);
            if candidate_budget == 0 {
                state.stats.memory_limited = true;
                state.warnings.push(Warning::new(
                    "METADATA_MEMORY_LIMIT",
                    format!(
                        "deleted-metadata pass reached its {} total materialisation limit",
                        human_size(ctx.limits.max_total_bytes)
                    ),
                ));
                return Ok(take_metadata_pass(&mut state));
            }
            if !process_metadata_entry(&ctx, &mut state, volume, entry)? {
                return Ok(take_metadata_pass(&mut state));
            }
        }
    }
    append_metadata_pass_warnings(&mut state, limits.max_candidates);
    Ok(take_metadata_pass(&mut state))
}
