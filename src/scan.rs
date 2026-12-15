#![deny(clippy::indexing_slicing, clippy::unwrap_used, clippy::expect_used)]

use crate::fs::{
    self as fsx, FsInfo, MetadataLimits, MetadataPieceKind, MetadataReads, VolumeCtx,
    DEFAULT_METADATA_LIMITS,
};
use crate::io::{read_exact_at, ImageSource, RegionLog, UnreadableRegion};
use crate::signatures::png::{
    png_chunk_header_plausible, png_first_crc_gap, png_split_chunk_crc_ok, PngCrcGap,
};
use crate::signatures::{
    analyze_with_limits, analyze_with_limits_meter, base_validity_checks, build_plan,
    validate_deep_detail, validate_deep_detail_meter, validate_repair, Analysis, FileType, Need,
    PdfEofMode, RepairError, RepairPlan, Status, ValidatedRepair, Validation, ValidationCheck,
    ValidationDetail, ValidationLimits, ValidationMode, Validity, WorkMeter,
};
use crate::util::{
    complement_extents, create_private_temp, hex, human_size, merge_extents, publish_file,
    sha256_hex, sha256_hex_with_suffix, sync_directory, unix_timestamp, Extent,
};
use anyhow::{bail, Context, Result};
use clap::ValueEnum;
use crc32fast::Hasher;
use rayon::prelude::*;
use serde::Serialize;
use sha2::Digest;
use std::any::Any;
use std::cell::RefCell;
use std::collections::{BinaryHeap, HashMap, HashSet, VecDeque};
use std::fs::{self, File};
use std::io::{ErrorKind, Write};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

type WorkLimit = (u64, FileType, u64, u64);
/// Offset, type and score of a candidate withheld by `--min-score` (H-02).
type LowScored = (u64, FileType, u8);

/// Test-only panic injection target. It exists only in builds with the
/// non-default `test-hooks` feature (D-143, LZ-11), so a release binary has no
/// way to inject a panic, from the library or from the environment.
#[cfg(feature = "test-hooks")]
#[doc(hidden)]
pub static TEST_PANIC_AT_OFFSET: AtomicU64 = AtomicU64::new(u64::MAX);

/// Enable the hidden panic seam for one candidate offset. Passing `u64::MAX`
/// disables it.
#[cfg(feature = "test-hooks")]
#[doc(hidden)]
pub fn set_test_panic_at_offset(offset: u64) {
    TEST_PANIC_AT_OFFSET.store(offset, Ordering::SeqCst);
}

#[cfg(feature = "test-hooks")]
fn test_panic_probe(offset: u64, stage: &str) {
    if TEST_PANIC_AT_OFFSET.load(Ordering::SeqCst) == offset {
        panic!("test-only panic injected at offset {offset} during {stage}");
    }
}

#[cfg(not(feature = "test-hooks"))]
#[inline(always)]
fn test_panic_probe(_offset: u64, _stage: &str) {}

fn panic_message(payload: &(dyn Any + Send)) -> String {
    if let Some(message) = payload.downcast_ref::<&str>() {
        (*message).to_string()
    } else if let Some(message) = payload.downcast_ref::<String>() {
        message.clone()
    } else {
        "non-string panic payload".to_string()
    }
}

mod interrupt;
mod png_chain;

pub use interrupt::{install_interrupt_handler, Interrupt};

/// A contained panic in one candidate or fragment-join attempt.
#[derive(Debug, Clone, Serialize)]
pub struct InternalError {
    /// Byte offset in the source image.
    pub offset: u64,
    /// Detected file type.
    #[serde(rename = "type")]
    pub file_type: FileType,
    /// Human-readable message.
    pub message: String,
}

/// Report schema version emitted by this build.
pub const SCHEMA_VERSION: u8 = 2;

/// Default bound for B-06 gap carving, in volume clusters.
pub const DEFAULT_MAX_GAP_CLUSTERS: u64 = 16;
/// Default bound on candidate joins evaluated by B-06.
pub const DEFAULT_MAX_FRAG_CANDIDATES: usize = 1024;
/// Default `--max-fragments`: the two-fragment joins of B-06 only.
pub const DEFAULT_MAX_FRAGMENTS: usize = 2;
/// Largest accepted `--max-fragments`.
pub const MAX_FRAGMENTS_LIMIT: usize = 8;
/// Default wall-clock budget for B-06 (milliseconds).
pub const DEFAULT_FRAG_TIME_LIMIT_MS: u64 = 5_000;
/// Default hard limit on header candidates evaluated in one run.
pub const DEFAULT_MAX_CANDIDATES: u64 = 1_000_000;
/// Default work limit for one candidate (analyzer + validator bytes).
pub const DEFAULT_MAX_WORK_PER_CANDIDATE: u64 = 256 * 1024 * 1024;
/// Default cap on bytes written by one scan.
pub const DEFAULT_MAX_OUTPUT: u64 = 4 * 1024 * 1024 * 1024;
/// Default overall scan wall-clock budget in seconds (0 = unlimited).
pub const DEFAULT_TIME_BUDGET_SECS: u64 = 0;
/// Default cap on detailed `regions[]` rows (0 = unlimited; H-27).
pub const DEFAULT_MAX_REGIONS: u64 = 4096;

/// H-12b: maximum number of lazy tasks materialised at once. Counting, quota
/// assignment and scanning stay in task order, so batching cannot change the
/// deterministic candidate prefix or the global candidate budget.
const SCAN_TASK_BATCH: usize = 64;

fn effective_max_candidates(opts: &ScanOptions) -> u64 {
    if opts.max_candidates == 0 {
        DEFAULT_MAX_CANDIDATES
    } else {
        opts.max_candidates
    }
}

fn effective_max_work(opts: &ScanOptions) -> u64 {
    if opts.max_work_per_candidate == 0 {
        u64::MAX
    } else {
        opts.max_work_per_candidate
    }
}

fn effective_max_output(opts: &ScanOptions) -> u64 {
    if opts.max_output == 0 {
        u64::MAX
    } else {
        opts.max_output
    }
}

/// Wall-clock safety net. Expiry is latched so every stage sees the same stop
/// decision; `--time-budget` results are flagged as nondeterministic.
#[derive(Debug, Clone)]
struct TimeBudget {
    started: Instant,
    limit: Duration,
    expired: Arc<AtomicBool>,
}

impl TimeBudget {
    fn new(started: Instant, limit: Duration) -> Self {
        Self {
            started,
            limit,
            expired: Arc::new(AtomicBool::new(false)),
        }
    }

    fn check(&self) -> bool {
        if !self.limit.is_zero()
            && !self.expired.load(Ordering::Relaxed)
            && self.started.elapsed() > self.limit
        {
            self.expired.store(true, Ordering::Relaxed);
        }
        self.expired.load(Ordering::Relaxed)
    }

    fn expired(&self) -> bool {
        self.expired.load(Ordering::Relaxed)
    }
}

/// Combined stop controller for the optional wall-clock budget and SIGINT.
/// Work-unit limits remain separate so their results stay deterministic.
#[derive(Debug, Clone)]
struct Stop {
    time: TimeBudget,
    interrupt: Option<Interrupt>,
}

impl Stop {
    fn new(started: Instant, limit: Duration, interrupt: Option<Interrupt>) -> Self {
        Self {
            time: TimeBudget::new(started, limit),
            interrupt,
        }
    }

    fn check(&self) -> bool {
        self.time.check() || self.interrupted()
    }

    fn interrupted(&self) -> bool {
        self.interrupt.as_ref().is_some_and(Interrupt::requested)
    }

    fn expired(&self) -> bool {
        self.time.expired()
    }
}

/// Bytes examined by one candidate's analyzers and validators.
#[derive(Debug)]
struct WorkCounter {
    limit: u64,
    used: u64,
}

impl WorkCounter {
    fn new(limit: u64) -> Self {
        Self { limit, used: 0 }
    }

    fn add(&mut self, bytes: u64) -> bool {
        if bytes > self.limit.saturating_sub(self.used) {
            false
        } else {
            self.used = self.used.saturating_add(bytes);
            true
        }
    }

    fn used(&self) -> u64 {
        self.used
    }

    /// A meter over the remaining per-candidate budget (H-44).
    fn meter(&self) -> WorkMeter {
        WorkMeter::new(self.limit.saturating_sub(self.used))
    }

    /// Fold analyzer/validator work back into the candidate total.
    fn absorb(&mut self, meter: &WorkMeter) {
        self.used = self.used.saturating_add(meter.used());
    }
}

/// Shared byte budget for concurrent working buffers.
///
/// H-08 changed `--max-memory` from a post-hoc cap on retained output into a
/// blocking permit pool. A request larger than the whole budget fails
/// immediately (a deterministic per-candidate skip); otherwise the caller
/// waits until enough permits are available. Threads waiting for growth first
/// release and drop their old buffer, so a worker holding no permit can always
/// make progress.
#[derive(Debug)]
struct MemoryBudget {
    limit: u64,
    used: Mutex<u64>,
    /// Number of threads currently parked on `changed` (H-42/P8). A release
    /// only signals when this is non-zero; a successful reserve frees nothing
    /// and must not wake anyone.
    waiters: AtomicUsize,
    changed: Condvar,
}

/// How often a blocked budget waiter re-checks `Stop` (H-53). 50 ms keeps a
/// SIGINT/time-budget response prompt without burning CPU on a small host.
const BUDGET_WAIT_POLL: Duration = Duration::from_millis(50);

/// Why an interruptible budget wait returned without a permit (H-53).
#[derive(Debug)]
enum BudgetWaitError {
    /// The request can never fit; deterministic caller-side skip.
    TooLarge(String),
    /// The caller's time budget or SIGINT fired while waiting.
    Interrupted,
    /// The `u64` accounting addition overflowed.
    Overflow(String),
}

impl std::fmt::Display for BudgetWaitError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::TooLarge(message) | Self::Overflow(message) => f.write_str(message),
            Self::Interrupted => f.write_str("budget wait interrupted"),
        }
    }
}

impl std::error::Error for BudgetWaitError {}

impl MemoryBudget {
    fn new(limit: u64) -> Self {
        Self {
            limit,
            used: Mutex::new(0),
            waiters: AtomicUsize::new(0),
            changed: Condvar::new(),
        }
    }

    fn limit(&self) -> u64 {
        self.limit
    }

    fn reserve(&self, bytes: u64, what: &str) -> Result<()> {
        self.reserve_impl(bytes, what, None)
            .map_err(anyhow::Error::new)
    }

    /// H-53: a waiter that honours `Stop`. The 50 ms poll makes a SIGINT or
    /// an expired `--time-budget` end a blocked scan instead of hanging it.
    fn reserve_interruptible(
        &self,
        bytes: u64,
        what: &str,
        stop: &Stop,
    ) -> std::result::Result<(), BudgetWaitError> {
        self.reserve_impl(bytes, what, Some(stop))
    }

    fn reserve_impl(
        &self,
        bytes: u64,
        what: &str,
        stop: Option<&Stop>,
    ) -> std::result::Result<(), BudgetWaitError> {
        if bytes > self.limit {
            return Err(BudgetWaitError::TooLarge(format!(
                "{what} requires {} which exceeds --max-memory {}",
                human_size(bytes),
                human_size(self.limit)
            )));
        }
        if bytes == 0 {
            return Ok(());
        }
        let mut used = self
            .used
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        loop {
            let Some(next) = used.checked_add(bytes) else {
                return Err(BudgetWaitError::Overflow(format!(
                    "{what} would overflow the --max-memory accounting"
                )));
            };
            if next <= self.limit {
                *used = next;
                // A successful reservation consumes capacity; waking other
                // waiters here would only make them re-check and sleep again.
                return Ok(());
            }
            if stop.is_some_and(Stop::check) {
                return Err(BudgetWaitError::Interrupted);
            }
            // Register while holding the mutex so a release cannot slip in
            // between the waiters increment and the actual wait.
            self.waiters.fetch_add(1, Ordering::SeqCst);
            let (guard, _) = self
                .changed
                .wait_timeout(used, BUDGET_WAIT_POLL)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            used = guard;
            self.waiters.fetch_sub(1, Ordering::SeqCst);
        }
    }

    /// H-53: give back `held` and acquire `want` without ever sleeping while
    /// holding a permit (no hold-and-wait). A release may unblock other
    /// workers before this waiter sleeps.
    ///
    /// Error contract (H-53 follow-up, L1): `TooLarge` is a precondition
    /// failure returned before the accounting is touched, so the caller still
    /// owns `held` and must keep it armed. `Interrupted` and `Overflow` are
    /// reported after `held` was given back, so the caller must `disarm` its
    /// guard on those. Disarming after `TooLarge` leaked the permit for the
    /// rest of the scan and wedged it on the next untimed reservation.
    fn exchange(
        &self,
        held: u64,
        want: u64,
        what: &str,
        stop: &Stop,
    ) -> std::result::Result<(), BudgetWaitError> {
        if want > self.limit {
            return Err(BudgetWaitError::TooLarge(format!(
                "{what} requires {} which exceeds --max-memory {}",
                human_size(want),
                human_size(self.limit)
            )));
        }
        let mut used = self
            .used
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *used = used.saturating_sub(held);
        if self.waiters.load(Ordering::SeqCst) > 0 {
            // Our release can be the event another worker is waiting for.
            self.changed.notify_all();
        }
        if want == 0 {
            return Ok(());
        }
        loop {
            let Some(next) = used.checked_add(want) else {
                return Err(BudgetWaitError::Overflow(format!(
                    "{what} would overflow the --max-memory accounting"
                )));
            };
            if next <= self.limit {
                *used = next;
                return Ok(());
            }
            if stop.check() {
                return Err(BudgetWaitError::Interrupted);
            }
            self.waiters.fetch_add(1, Ordering::SeqCst);
            let (guard, _) = self
                .changed
                .wait_timeout(used, BUDGET_WAIT_POLL)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            used = guard;
            self.waiters.fetch_sub(1, Ordering::SeqCst);
        }
    }

    /// H-48: non-blocking sibling of [`Self::reserve`]. `Ok(false)` means the
    /// bytes do not fit now; the caller falls back to the drop-and-block path.
    fn try_reserve(&self, bytes: u64, what: &str) -> Result<bool> {
        if bytes == 0 {
            return Ok(true);
        }
        let mut used = self
            .used
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(next) = used.checked_add(bytes) else {
            bail!("{what} would overflow the --max-memory accounting");
        };
        if next <= self.limit {
            *used = next;
            Ok(true)
        } else {
            Ok(false)
        }
    }

    fn release(&self, bytes: u64) {
        if bytes == 0 {
            return;
        }
        let wake = {
            let mut used = self
                .used
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            *used = used.saturating_sub(bytes);
            // Only a release can unblock a waiter. `notify_all` is required:
            // waiters ask for different sizes, and `notify_one` can wake a
            // waiter that still does not fit while a smaller one sleeps.
            self.waiters.load(Ordering::SeqCst) > 0
        };
        if wake {
            self.changed.notify_all();
        }
    }
}

/// H-49/Q21: decoded-chunk cache size charged to `--max-memory`.
///
/// Two 4 MiB discovery windows per worker (the amount a sequential task can
/// reuse), capped at a quarter of the budget with a 256 KiB floor so small
/// budgets keep the historical working set. The scanner subtracts the applied
/// size from the budget before any worker reserves memory.
fn container_cache_bytes(threads: usize, max_memory: u64) -> u64 {
    const WINDOW: u64 = 4 * 1024 * 1024;
    const FLOOR: u64 = 256 * 1024;
    let per_thread = (threads.max(1) as u64).saturating_mul(2 * WINDOW);
    per_thread.min(max_memory / 4).max(FLOOR)
}

/// RAII reservation against a [`MemoryBudget`].
#[derive(Debug)]
struct BudgetGuard<'a> {
    budget: &'a MemoryBudget,
    bytes: u64,
}

impl<'a> BudgetGuard<'a> {
    fn reserve(budget: &'a MemoryBudget, bytes: u64, what: &str) -> Result<Self> {
        budget.reserve(bytes, what)?;
        Ok(Self { budget, bytes })
    }

    /// H-53: blocking reserve that wakes on `Stop`.
    fn reserve_interruptible(
        budget: &'a MemoryBudget,
        bytes: u64,
        what: &str,
        stop: &Stop,
    ) -> std::result::Result<Self, BudgetWaitError> {
        budget.reserve_interruptible(bytes, what, stop)?;
        Ok(Self { budget, bytes })
    }

    /// H-53: adopt a permit that [`MemoryBudget::exchange`] already charged.
    fn assume(budget: &'a MemoryBudget, bytes: u64) -> Self {
        Self { budget, bytes }
    }

    fn held(&self) -> u64 {
        self.bytes
    }

    /// Drop the guard without releasing: the permit was transferred to a
    /// `MemoryBudget::exchange` call (H-53).
    fn disarm(&mut self) {
        self.bytes = 0;
    }

    fn release(&mut self) {
        if self.bytes != 0 {
            self.budget.release(self.bytes);
            self.bytes = 0;
        }
    }

    /// H-48: extend this guard after a successful [`MemoryBudget::try_reserve`].
    /// The delta was already charged to the budget by that call.
    fn absorb(&mut self, bytes: u64) {
        debug_assert!(self.bytes.checked_add(bytes).is_some());
        self.bytes = self.bytes.saturating_add(bytes);
    }
}

impl Drop for BudgetGuard<'_> {
    fn drop(&mut self) {
        if self.bytes != 0 {
            self.budget.release(self.bytes);
        }
    }
}

/// The `ScanMode` enumeration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ScanMode {
    /// Detect volumes and scan every allocated and unallocated region (default).
    #[value(help = "detect volumes and scan all regions (default)")]
    Auto,
    /// Scan only unallocated space of the detected volumes.
    #[value(help = "scan only unallocated space")]
    Unallocated,
    /// Treat the whole image as one flat byte stream.
    #[value(help = "treat the whole image as one byte stream")]
    Raw,
    /// Scan only allocated regions of the detected volumes.
    #[value(help = "scan only allocated regions")]
    Allocated,
}

impl ScanMode {
    /// Method.
    pub fn as_str(self) -> &'static str {
        match self {
            ScanMode::Auto => "auto",
            ScanMode::Unallocated => "unallocated",
            ScanMode::Raw => "raw",
            ScanMode::Allocated => "allocated",
        }
    }
}

/// Where a candidate header may start.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum, Serialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum AlignMode {
    /// Preserve the historical behaviour: every byte is a candidate.
    #[default]
    None,
    /// Cluster boundary for FS-aware modes, sector boundary for raw.
    Auto,
    /// Cluster boundary of the volume's data area.
    Cluster,
    /// 512-byte sector boundary.
    Sector,
}

/// Durability policy for written output files (`--sync`, H-38).
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum, Serialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum SyncMode {
    /// Flush each file before it is renamed into place.
    Each,
    /// Flush a bounded batch of files (one `syncfs` on Linux), rename the
    /// batch, then flush the touched directories once (the default after
    /// §9 Q14).
    #[default]
    Batch,
    /// Do not flush data or directories (explicit opt-out).
    None,
}

/// Configuration/data structure.
#[derive(Clone)]
pub struct ScanOptions {
    /// File types enabled for this scan.
    pub types: Vec<FileType>,
    /// Scan mode (raw or filesystem-aware).
    pub mode: ScanMode,
    /// Minimum carved file size in bytes.
    pub min_size: u64,
    /// Maximum carved file size in bytes.
    pub max_size: u64,
    /// Maximum size for truncated/partial carvings in bytes.
    pub max_truncated_size: u64,
    /// Maximum working memory budget in bytes.
    pub max_memory: u64,
    /// Maximum working memory for one decode validator
    /// (0 = the default validator bound).  The legacy report field
    /// `max_decode_bytes` mirrors this value.
    pub max_validator_memory: u64,
    /// Scan chunk size in bytes.
    pub chunk_size: u64,
    /// Number of worker threads (0 = auto).
    pub threads: usize,
    /// Minimum heuristic score to emit.
    pub min_score: u8,
    /// Whether repair attempts are enabled.
    pub repair: bool,
    /// Score a validated repair on the repaired bytes (§9 Q13; opt-in).
    pub score_repaired: bool,
    /// Emit only complete files when true.
    pub complete_only: bool,
    /// Emit only files whose authoritative validity is verified.
    pub verified_only: bool,
    /// PDF EOF handling mode.
    pub pdf_eof: PdfEofMode,
    /// Whether to dedupe by content hash.
    pub dedupe_hashes: bool,
    /// Whether to suppress nested carvings.
    pub suppress_nested: bool,
    /// Validation mode.
    pub validate: ValidationMode,
    /// Alignment requirement in bytes.
    pub align: AlignMode,
    /// Durability policy for written outputs (H-38; default `batch` after §9 Q14).
    pub sync: SyncMode,
    /// Overwrite existing output when true.
    pub force: bool,
    /// Suppress non-essential console output.
    pub quiet: bool,
    /// Enable verbose console output.
    pub verbose: bool,
    /// Manifest output path, if requested.
    pub manifest: bool,
    /// Partition selection in effect (`largest`, `all` or a 1-based number).
    pub partition: String,
    /// Whether `--include-gaps` added the out-of-partition regions.
    pub include_gaps: bool,
    /// Hard limit on header candidates evaluated (0 = use the default limit).
    pub max_candidates: u64,
    /// Analyzer + validator bytes allowed for one candidate (0 = unlimited).
    pub max_work_per_candidate: u64,
    /// Cap on bytes written by one scan (0 = unlimited).
    pub max_output: u64,
    /// Overall scan wall-clock budget (0 = unlimited).
    pub time_budget: Duration,
    /// Cap on detailed `regions[]` rows; summarisation preserves coverage and
    /// scanned-byte accounting (0 = unlimited; H-27).
    pub max_regions: u64,
    /// Opt in to bounded bifragment gap carving (B-06).
    pub fragment_recovery: bool,
    /// Largest permitted gap between two joined fragments, in clusters.
    pub max_gap: u64,
    /// Maximum number of candidate joins evaluated during a scan.
    pub max_frag_candidates: usize,
    /// Wall-clock budget for the fragment-recovery stage.
    pub frag_time_limit: Duration,
    /// Most fragments one PNG may be assembled from (2 = B-06 as before).
    pub max_fragments: usize,
    /// H-27: opt in to a second pass over one volume's free-space stream.
    pub free_stream: bool,
    /// H-28/H-29: opt in to deleted filesystem metadata recovery.
    pub metadata: bool,
}

impl ScanOptions {
    /// Serialisable snapshot of the effective options for the report.
    pub fn report_options(&self) -> ReportOptions {
        let max_candidates = effective_max_candidates(self);
        let limits = ValidationLimits::new(self.max_validator_memory);
        ReportOptions {
            types: self.types.iter().map(|t| t.ext().to_string()).collect(),
            mode: self.mode.as_str().to_string(),
            min_size: self.min_size,
            max_size: self.max_size,
            max_truncated_size: self.max_truncated_size,
            max_memory: self.max_memory,
            max_decode_bytes: limits.max_png_decoded_bytes,
            max_validator_memory: limits.max_validator_memory,
            chunk_size: self.chunk_size,
            threads: self.threads,
            min_score: self.min_score,
            repair: self.repair,
            complete_only: self.complete_only,
            verified_only: self.verified_only,
            pdf_eof: self.pdf_eof.to_string(),
            dedupe_hashes: self.dedupe_hashes,
            suppress_nested: self.suppress_nested,
            validate: self.validate,
            align: self.align,
            partition: self.partition.clone(),
            include_gaps: self.include_gaps,
            max_candidates,
            max_work_per_candidate: self.max_work_per_candidate,
            max_output: self.max_output,
            time_budget_ms: self.time_budget.as_millis() as u64,
            max_regions: self.max_regions,
            // B-06 fields are omitted entirely when the stage is disabled so
            // the default report remains byte-for-byte compatible.
            fragment_recovery: self.fragment_recovery.then_some(true),
            max_gap: self.fragment_recovery.then_some(self.max_gap),
            max_frag_candidates: self
                .fragment_recovery
                .then_some(self.max_frag_candidates as u64),
            frag_time_limit_ms: self
                .fragment_recovery
                .then_some(self.frag_time_limit.as_millis() as u64),
            max_fragments: (self.fragment_recovery && self.max_fragments > DEFAULT_MAX_FRAGMENTS)
                .then_some(self.max_fragments as u64),
            free_stream: self.free_stream.then_some(true),
            metadata: self.metadata.then_some(true),
        }
    }
}

impl Default for ScanOptions {
    fn default() -> Self {
        Self {
            types: FileType::all().to_vec(),
            mode: ScanMode::Auto,
            min_size: 256,
            max_size: 64 * 1024 * 1024,
            max_truncated_size: 16 * 1024 * 1024,
            max_memory: 1024 * 1024 * 1024,
            max_validator_memory: ValidationLimits::default().max_validator_memory,
            chunk_size: 64 * 1024,
            threads: 0,
            min_score: 50,
            repair: false,
            score_repaired: true,
            complete_only: false,
            verified_only: false,
            pdf_eof: PdfEofMode::Smart,
            dedupe_hashes: false,
            suppress_nested: true,
            validate: ValidationMode::Structure,
            align: AlignMode::None,
            sync: SyncMode::Batch,
            force: false,
            quiet: true,
            verbose: false,
            manifest: false,
            partition: "largest".to_string(),
            include_gaps: false,
            max_candidates: DEFAULT_MAX_CANDIDATES,
            max_work_per_candidate: DEFAULT_MAX_WORK_PER_CANDIDATE,
            max_output: DEFAULT_MAX_OUTPUT,
            time_budget: Duration::from_secs(DEFAULT_TIME_BUDGET_SECS),
            max_regions: DEFAULT_MAX_REGIONS,
            // D-143 (LZ-09): B-06 is opt-in, as on the command line and in
            // DECISIONS; library callers now get the same default.
            fragment_recovery: false,
            max_gap: DEFAULT_MAX_GAP_CLUSTERS,
            max_frag_candidates: DEFAULT_MAX_FRAG_CANDIDATES,
            frag_time_limit: Duration::from_millis(DEFAULT_FRAG_TIME_LIMIT_MS),
            max_fragments: DEFAULT_MAX_FRAGMENTS,
            free_stream: false,
            metadata: false,
        }
    }
}

/// Hidden fuzz entry point for one B-06 join attempt. It derives bounded
/// candidate offsets from the fuzz bytes and calls the production join path
/// directly; unlike the scan pipeline it deliberately does not catch panics so
/// libFuzzer can report parser defects.
#[doc(hidden)]
pub fn fuzz_fragment_join(data: &[u8]) {
    use crate::image::fuzz_support::{bounded_u64, fragment_fuzz, MemSource};

    let data = fragment_fuzz(data);
    let source = MemSource::new(data.clone());
    let len = source.len();
    if len == 0 {
        return;
    }
    let opts = ScanOptions {
        types: FileType::all().to_vec(),
        fragment_recovery: true,
        max_size: data.len() as u64,
        max_work_per_candidate: 1024 * 1024,
        max_memory: 16 * 1024 * 1024,
        ..ScanOptions::default()
    };
    let budget = Arc::new(MemoryBudget::new(opts.max_memory));

    for (type_index, &kind) in FileType::all().iter().enumerate() {
        let candidate = Candidate {
            offset: 0,
            extent_end: len,
            extent_id: type_index,
            kind,
        };
        for attempt in 0..4usize {
            let base = 64 + (type_index * 4 + attempt) * 32;
            let cut = bounded_u64(fuzz_u64_at(&data, base), 1, len);
            let tail_start = bounded_u64(fuzz_u64_at(&data, base + 8), cut, len);
            let footer_end = bounded_u64(fuzz_u64_at(&data, base + 16), tail_start, len);
            let gap_clusters = fuzz_u64_at(&data, base + 24) % (DEFAULT_MAX_GAP_CLUSTERS + 1);
            let join = FragmentJoin {
                cut,
                tail_start,
                footer_end,
                gap_clusters,
                gap_matches: 0,
                png_oracle: (fuzz_u64_at(&data, base + 28) & 1) == 1,
            };
            let _ = try_fragment_join(&source, &candidate, &join, &opts, &budget, None);
        }
    }
}

/// Hidden fuzz entry point for the H-30 PNG CRC oracle helpers.
#[doc(hidden)]
pub fn fuzz_png_crc_oracle(data: &[u8]) {
    use crate::image::fuzz_support::fragment_fuzz;

    let data = fragment_fuzz(data);
    let Some(gap) = png_first_crc_gap(&data, data.len()) else {
        let _ = png_chunk_header_plausible(&data);
        return;
    };
    match gap {
        PngCrcGap::Broken {
            ctype,
            data_start,
            chunk_len,
            stored_crc,
            ..
        } => {
            let end = data_start.saturating_add(chunk_len).min(data.len());
            let prefix = data.get(data_start..end).unwrap_or(&[]);
            let stored = stored_crc.unwrap_or_else(|| fuzz_u64_at(&data, 0) as u32);
            let _ = png_split_chunk_crc_ok(&ctype, prefix, &[], stored);
            let _ = png_split_chunk_crc_ok(&ctype, &[], prefix, stored);
        }
        PngCrcGap::Boundary { last_chunk_end } => {
            let _ = png_chunk_header_plausible(data.get(last_chunk_end..).unwrap_or(&[]));
        }
    }
}

fn fuzz_u64_at(data: &[u8], offset: usize) -> u64 {
    let mut bytes = [0u8; 8];
    for (i, byte) in bytes.iter_mut().enumerate() {
        *byte = data.get(offset + i).copied().unwrap_or(0);
    }
    u64::from_le_bytes(bytes)
}

fn push_input_warnings(input_info: &InputInfo, warnings: &mut Vec<Warning>) {
    if input_info.unchanged == Some(false) {
        warnings.push(Warning::new(
            "IMAGE_MODIFIED",
            "source image size or mtime changed during the scan",
        ));
    }
}

fn build_input_info(
    image: &str,
    image_len: u64,
    image_identity: Option<&crate::io::SourceIdentity>,
    ctx: &ScanContext,
) -> InputInfo {
    let (size_after, modified_unix_after, readable) = match image_identity {
        Some(identity) => identity.current(),
        // Stdin has no backing path; the spool is controlled by this process.
        None => (image_len, ctx.image_mtime, true),
    };
    let physical_size = image_identity.map_or(
        ctx.input_physical_size.unwrap_or(image_len),
        crate::io::SourceIdentity::initial_size,
    );
    let physical_size_after = if image_identity.is_some() {
        size_after
    } else {
        physical_size
    };
    // Container logical capacity is fixed when the image is opened. Raw and
    // split sources have no separate physical layer, so their logical size
    // follows the backing files if those change during the run.
    let logical_size_after = if matches!(ctx.input_format.as_str(), "raw" | "split" | "stdin") {
        physical_size_after
    } else {
        image_len
    };
    let unchanged = image_identity.map(|identity| {
        readable
            && size_after == identity.initial_size()
            && modified_unix_after == identity.initial_mtime()
    });
    InputInfo {
        path: image.to_string(),
        size: image_len,
        sha256: ctx.image_sha256.clone(),
        modified_unix: ctx.image_mtime,
        size_after,
        modified_unix_after,
        unchanged,
        logical_size: image_len,
        logical_size_after,
        physical_size,
        physical_size_after,
        format: ctx.input_format.clone(),
        files: image_identity.map_or_else(Vec::new, |identity| identity.files().to_vec()),
    }
}

/// Run-specific metadata that is not a scanning option.
#[derive(Debug, Clone)]
pub struct ScanContext {
    /// Command-line arguments used for the run.
    pub argv: Vec<String>,
    /// Case identifier, if provided.
    pub case_id: Option<String>,
    /// Examiner name, if provided.
    pub examiner: Option<String>,
    /// SHA-256 of the input image before scan.
    pub image_sha256: Option<String>,
    /// Input image mtime (Unix seconds) before scan.
    pub image_mtime: Option<u64>,
    /// Resolved container format emitted in `input.format`.
    pub input_format: String,
    /// Physical backing size for sources without a `SourceIdentity` (stdin).
    pub input_physical_size: Option<u64>,
    /// Optional save/resume of the header-discovery result.
    pub session: crate::session::SessionSpec,
}

impl Default for ScanContext {
    fn default() -> Self {
        Self {
            argv: Vec::new(),
            case_id: None,
            examiner: None,
            image_sha256: None,
            image_mtime: None,
            input_format: "raw".into(),
            input_physical_size: None,
            session: crate::session::SessionSpec::default(),
        }
    }
}

/// Configuration/data structure.
#[derive(Debug, Clone, Serialize)]
pub struct ToolInfo {
    /// Name.
    pub name: String,
    /// Version string.
    pub version: String,
    /// Source commit hash, when known.
    pub commit: String,
    /// Rust compiler version used to build this binary.
    pub rustc: String,
    /// zlib back-end selected by flate2 at build time (H-62).
    pub inflate_backend: String,
}

/// D-144 (LZ-14): the build commit stored in the binary as one marker string,
/// `lazare-build-commit=<commit>`, so `scripts/check_dist.sh` can read it
/// from a binary it cannot run. `black_box` keeps the optimiser from copying
/// the short commit into instructions, which would split the marker.
const BUILD_COMMIT_MARKER: &str = concat!("lazare-build-commit=", env!("LAZARE_GIT_COMMIT"), "\0");

fn build_commit() -> &'static str {
    let marker = std::hint::black_box(BUILD_COMMIT_MARKER);
    marker
        .strip_prefix("lazare-build-commit=")
        .and_then(|rest| rest.strip_suffix('\0'))
        .filter(|commit| !commit.is_empty())
        .unwrap_or("unknown")
}

impl ToolInfo {
    /// H-62: the values are fixed at build time; `inflate_backend` comes from
    /// `Cargo.lock` through `build.rs`, so a report states which decoder made
    /// the corrupt-stream cut decisions.
    fn current() -> Self {
        Self {
            name: "Lazare".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            commit: build_commit().into(),
            rustc: env!("LAZARE_RUSTC").into(),
            inflate_backend: format!(
                "miniz_oxide {} (flate2 {})",
                option_env!("LAZARE_MINIZ_OXIDE_VERSION").unwrap_or("unknown"),
                option_env!("LAZARE_FLATE2_VERSION").unwrap_or("unknown")
            ),
        }
    }
}

/// Configuration/data structure.
#[derive(Debug, Clone, Serialize)]
pub struct InputInfo {
    /// Path on disk.
    pub path: String,
    /// Size in bytes.
    pub size: u64,
    /// SHA-256 digest.
    pub sha256: Option<String>,
    /// Modification time as Unix seconds.
    pub modified_unix: Option<u64>,
    /// Input size after scan, when rechecked.
    pub size_after: u64,
    /// Input mtime after scan, when rechecked.
    pub modified_unix_after: Option<u64>,
    /// Unknown for stdin, which has no stable backing path (H-25).
    pub unchanged: Option<bool>,
    /// Logical image bytes exposed by the container (H-25).
    pub logical_size: u64,
    /// Logical input size after scan, when rechecked.
    pub logical_size_after: u64,
    /// Sum of the physical bytes in the backing files (H-25).
    pub physical_size: u64,
    /// Physical input size after scan, when rechecked.
    pub physical_size_after: u64,
    /// Resolved container format, never `auto` (H-25).
    pub format: String,
    /// Backing files with their observed sizes and mtimes (H-25).
    pub files: Vec<crate::io::SourceFile>,
}

/// Configuration/data structure.
#[derive(Debug, Clone, Serialize)]
pub struct ReportOptions {
    /// File types enabled for this scan.
    pub types: Vec<String>,
    /// Scan mode (raw or filesystem-aware).
    pub mode: String,
    /// Minimum carved file size in bytes.
    pub min_size: u64,
    /// Maximum carved file size in bytes.
    pub max_size: u64,
    /// Maximum size for truncated/partial carvings in bytes.
    pub max_truncated_size: u64,
    /// Maximum working memory budget in bytes.
    pub max_memory: u64,
    /// Maximum bytes decoded by validators.
    pub max_decode_bytes: u64,
    /// H-05: authoritative name for the shared decode-validator budget.
    pub max_validator_memory: u64,
    /// Scan chunk size in bytes.
    pub chunk_size: u64,
    /// Number of worker threads (0 = auto).
    pub threads: usize,
    /// Minimum heuristic score to emit.
    pub min_score: u8,
    /// Whether repair attempts are enabled.
    pub repair: bool,
    /// Emit only complete files when true.
    pub complete_only: bool,
    /// Emit only files whose authoritative validity is verified.
    pub verified_only: bool,
    /// PDF EOF handling mode.
    pub pdf_eof: String,
    /// Whether to dedupe by content hash.
    pub dedupe_hashes: bool,
    /// Whether to suppress nested carvings.
    pub suppress_nested: bool,
    /// Validation mode.
    pub validate: ValidationMode,
    /// Alignment requirement in bytes.
    pub align: AlignMode,
    /// Partition selection mode.
    pub partition: String,
    /// Whether to include gaps between partitions.
    pub include_gaps: bool,
    /// Maximum number of candidates to process.
    pub max_candidates: u64,
    /// Maximum work units per candidate.
    pub max_work_per_candidate: u64,
    /// Maximum total output bytes.
    pub max_output: u64,
    /// Wall-clock time budget in milliseconds.
    pub time_budget_ms: u64,
    /// Effective `regions[]` detail cap (0 = unlimited; H-27).
    pub max_regions: u64,
    /// Whether fragment recovery is enabled.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fragment_recovery: Option<bool>,
    /// Maximum fragment gap in bytes/clusters as configured.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_gap: Option<u64>,
    /// Maximum fragment candidates to consider.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_frag_candidates: Option<u64>,
    /// Fragment recovery time limit in milliseconds.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub frag_time_limit_ms: Option<u64>,
    /// Most fragments of one PNG chain (omitted unless above 2).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_fragments: Option<u64>,
    /// H-27 free-space stream pass was enabled (omitted otherwise).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub free_stream: Option<bool>,
    /// H-28/H-29 deleted-metadata pass was enabled (omitted otherwise).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub metadata: Option<bool>,
}

/// Configuration/data structure.
#[derive(Debug, Clone, Serialize)]
pub struct Fragment {
    /// Byte offset in the source image.
    pub offset: u64,
    /// Length in bytes.
    pub len: u64,
}

/// A structured report warning: a stable `code` plus a human message.
///
/// Codes that mean "the run did not read part of the image" make the CLI
/// exit with code 3 (finished but incomplete, see `docs/DECISIONS.md`).
#[derive(Debug, Clone, Serialize)]
pub struct Warning {
    /// Warning code.
    pub code: String,
    /// Human-readable message.
    pub message: String,
    /// Detected file type when the warning concerns one candidate (H-25).
    #[serde(rename = "type", skip_serializing_if = "Option::is_none")]
    pub file_type: Option<FileType>,
    /// Source offset of the candidate when applicable (H-25).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub offset: Option<u64>,
    /// Candidate size when applicable (H-25).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
    /// Number of identical `(code, type)` warnings collapsed into this entry
    /// (H-42/P16). Omitted when the warning was not aggregated.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub count: Option<u64>,
}

impl Warning {
    /// The `new` associated function.
    pub fn new(code: &str, message: impl Into<String>) -> Self {
        Self {
            code: code.to_string(),
            message: message.into(),
            file_type: None,
            offset: None,
            size: None,
            count: None,
        }
    }

    /// A warning about one specific truncated candidate (H-25).
    pub fn for_candidate(
        code: &str,
        message: impl Into<String>,
        file_type: FileType,
        offset: u64,
        size: u64,
    ) -> Self {
        Self {
            code: code.to_string(),
            message: message.into(),
            file_type: Some(file_type),
            offset: Some(offset),
            size: Some(size),
            count: None,
        }
    }

    /// True when the warning means evidence was left unscanned or the run was
    /// degraded; such runs exit with code 3.
    pub fn incomplete(&self) -> bool {
        matches!(
            self.code.as_str(),
            "VOLUME_NOT_SCANNED"
                | "GAP_NOT_SCANNED"
                | "VOLUME_UNSUPPORTED"
                | "VOLUME_PARSE_FAILED"
                | "FS_DETECTION_FAILED"
                | "IMAGE_MODIFIED"
                | "SPLIT_SEGMENT_GAP"
                | "UNREADABLE_REGION"
                | "READ_ABORTED"
                | "CANDIDATE_SKIPPED_UNREADABLE"
                | "CANDIDATE_SKIPPED_BUDGET"
                | "SOURCE_CHANGED"
                | "CANDIDATE_LIMIT"
                | "FRAGMENT_CANDIDATE_LIMIT"
                | "WORK_LIMIT"
                | "TIME_LIMIT"
                | "FRAGMENT_TIME_LIMIT"
                | "OUTPUT_LIMIT"
                | "OUTPUT_WRITE_FAILED"
                | "TRUNCATED_TOO_LARGE"
                | "CANDIDATE_PANIC"
                | "METADATA_TIME_LIMIT"
                | "METADATA_PARSE_FAILED"
                | "METADATA_MEMORY_LIMIT"
                | "METADATA_CANDIDATE_LIMIT"
                | "METADATA_MFT_SKIPPED"
                | "METADATA_MFT_LIMIT"
                | "SESSION_NOT_SAVED"
        )
    }
}

/// Collapse repeated warnings with the same `(code, type)` into their first
/// occurrence and record the total in `count` (H-42/P16).
///
/// The scan warns per skipped or oversized candidate. Keeping one entry per
/// candidate makes the report grow with the candidate count even though the
/// messages carry the same actionable information. The first message, offset
/// and size are kept; the `count` field is additive and omitted for a single
/// warning, so reports without duplicates keep their previous shape.
fn aggregate_warnings(warnings: Vec<Warning>) -> Vec<Warning> {
    let mut positions: HashMap<(String, Option<FileType>), usize> = HashMap::new();
    let mut out: Vec<Warning> = Vec::new();
    for warning in warnings {
        let key = (warning.code.clone(), warning.file_type);
        match positions.get(&key).copied() {
            Some(index) => {
                if let Some(entry) = out.get_mut(index) {
                    let count = entry.count.unwrap_or(1);
                    entry.count = Some(count.saturating_add(1));
                }
            }
            None => {
                positions.insert(key, out.len());
                out.push(warning);
            }
        }
    }
    out
}

/// Compact summary of one detected volume in `volumes[]` (A-07).
#[derive(Debug, Clone, Serialize)]
pub struct VolumeSummary {
    /// 1-based position among the detected volumes.
    pub index: usize,
    /// Filesystem kind/name.
    pub fs: String,
    /// Byte offset in the source image.
    pub offset: u64,
    /// Length in bytes.
    pub length: u64,
    /// Cluster size in bytes.
    pub cluster_size: u64,
    /// Free bytes in the volume.
    pub free_bytes: u64,
    /// Partition index, when applicable.
    pub partition_index: Option<usize>,
    /// Whether this run reads the volume.
    pub scanned: bool,
}

impl VolumeSummary {
    /// The `from_fs` associated function.
    pub fn from_fs(index: usize, fs: &FsInfo, scanned: bool) -> Self {
        Self {
            index,
            fs: fs.kind.to_string(),
            offset: fs.offset,
            length: fs.length,
            cluster_size: fs.cluster_size,
            free_bytes: fs.free_bytes(),
            partition_index: fs.partition_index,
            scanned,
        }
    }
}

/// H-30: provenance for a PNG CRC-guided two-fragment join.
#[derive(Debug, Clone, Serialize)]
pub struct JoinEvidence {
    /// Oracle used to find the gap. Currently always `png_chunk_crc`.
    pub method: String,
    /// Physical cluster boundary where the head fragment ends.
    pub cut: u64,
    /// Physical cluster boundary where the tail fragment starts.
    pub tail_start: u64,
    /// Number of clusters skipped between the two fragments.
    pub gap_clusters: u64,
    /// False when more than one `(cut, gap)` deep-validated for this head.
    pub unique: bool,
}

/// H-30: one deep-validated `(cut, gap)` solution for an ambiguous head.
#[derive(Debug, Clone, Serialize)]
pub struct JoinAlternative {
    /// Physical cluster boundary where the head fragment ends.
    pub cut: u64,
    /// Physical cluster boundary where the tail fragment starts.
    pub tail_start: u64,
    /// Number of clusters skipped between the two fragments.
    pub gap_clusters: u64,
    /// SHA-256 of this deep-validated reconstruction.
    pub sha256: String,
    /// Honesty label of this deep-validated reconstruction.
    pub validity: Validity,
}

/// Configuration/data structure.
#[derive(Debug, Clone, Serialize)]
pub struct CarvedFile {
    /// Sequence number in scan output.
    pub seq: u64,
    /// Detected file type.
    #[serde(rename = "type")]
    pub file_type: FileType,
    /// Byte offset in the source image.
    pub offset: u64,
    /// Size in bytes.
    pub size: u64,
    /// Bytes carved/written for this file.
    pub carved_size: u64,
    /// SHA-256 digest.
    pub sha256: String,
    /// Legacy status label.
    pub status: Status,
    /// Heuristic confidence score (0-100).
    pub score: u8,
    /// Width in pixels, when known.
    pub width: Option<u32>,
    /// Height in pixels, when known.
    pub height: Option<u32>,
    /// Whether repair was applied.
    pub repaired: bool,
    /// Path on disk.
    pub path: String,
    /// Human-readable notes.
    pub notes: Vec<String>,
    /// Legacy validation outcome.
    pub validation: Validation,
    /// Authoritative honesty label; legacy `validation`/`status` are preserved.
    pub validity: Validity,
    /// Short machine-readable reason for `validity`.
    pub validity_reason: String,
    /// Trailing zero bytes removed from a salvaged prefix.
    pub tail_trimmed_bytes: u64,
    /// Whether the candidate offset satisfied the effective alignment mode.
    pub aligned: bool,
    /// Sequence of the containing file when nested output is retained.
    pub nested_in: Option<u64>,
    /// Final output digest when repair changed the carved bytes.
    pub sha256_output: Option<String>,
    /// True only when a repair passed the deep validator and changed the output.
    pub repair_validated: bool,
    /// Rows retained by a validated PNG/JPEG crop; null for other files.
    pub recovered_rows: Option<u32>,
    /// Row count declared by the original PNG/JPEG header; null otherwise.
    pub total_rows: Option<u32>,
    /// Ratio of retained rows to declared rows; null for other files.
    pub recovered_fraction: Option<f64>,
    /// Bytes covered by validation.
    pub validated_bytes: u64,
    /// Logical block address, when known.
    pub lba: u64,
    /// Cluster number, when known.
    pub cluster: Option<u64>,
    /// Partition index, when applicable.
    pub partition_index: Option<usize>,
    /// Extent identifier.
    pub extent_id: usize,
    /// Whether the source region was allocated.
    pub allocated: Option<bool>,
    /// Carving source kind.
    pub source: String,
    /// Fragment ranges composing the carved file.
    pub fragments: Vec<Fragment>,
    /// Structured checks that were actually performed for this file.
    #[serde(rename = "checks")]
    pub validation_checks: Vec<ValidationCheck>,
    /// Number of deep-validation checks made for a B-06 stitch.
    ///
    /// Rust field name is retained for compatibility with existing tests; the
    /// JSON key is `fragment_checks` so `checks` can be the H-16 check array.
    #[serde(rename = "fragment_checks", skip_serializing_if = "Option::is_none")]
    pub checks: Option<u64>,
    /// Confidence in a B-06 stitch (the structural score of the accepted join).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub confidence: Option<u8>,
    /// Number of joins that deep-validated for one B-06 head (H-29).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub alternatives: Option<u64>,
    /// H-30: CRC-oracle provenance for a PNG bifragment join.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub join: Option<JoinEvidence>,
    /// H-30: every deep-validated `(cut, gap)` solution for this head.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub join_alternatives: Option<Vec<JoinAlternative>>,
    /// SHA-256 of the bytes read before a repair changed the output.
    /// Absent whenever output bytes are identical to the source bytes.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sha256_original: Option<String>,
    /// H-28/H-29: recovered display name. Never used to build output paths.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub original_name: Option<String>,
    /// H-28/H-29: modified time from the deleted metadata, when available.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mtime: Option<String>,
    /// H-28: true when a FAT file was assumed to occupy contiguous clusters.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub contiguous_assumed: Option<bool>,
    /// H-28/H-29: number of clusters/runs found overwritten after recovery.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub overwritten_clusters: Option<u64>,
    /// H-28/H-29: stable notes from the metadata parser and validation.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub metadata_notes: Option<Vec<String>>,
    /// H-29: zero-filled bytes contributed by sparse runs.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sparse_bytes: Option<u64>,
}

fn is_zero(value: &usize) -> bool {
    *value == 0
}

/// Configuration/data structure.
#[derive(Debug, Default, Clone, Serialize)]
pub struct ScanStats {
    /// Number of candidates examined.
    pub candidates: usize,
    /// Number of files carved.
    pub carved: usize,
    /// Number of candidate or join panics contained during this scan.
    pub internal_errors: usize,
    /// Number of candidates rejected.
    pub rejected: usize,
    /// Candidates rejected below minimum size.
    pub below_min_size: usize,
    /// Candidates rejected below minimum score.
    pub below_min_score: usize,
    /// Candidates skipped by complete-only mode.
    pub skipped_complete_only: usize,
    /// Candidates skipped by verified-only mode.
    pub skipped_verified_only: usize,
    /// Candidates rejected as too-large truncated outputs.
    pub too_large_truncated: usize,
    /// Duplicate outputs suppressed by hash.
    pub duplicate_hashes: usize,
    /// Nested outputs suppressed.
    pub suppressed_nested: usize,
    /// Number of truncated outputs.
    pub truncated: usize,
    /// Whether repair was applied.
    pub repaired: usize,
    /// Total bytes written to output files.
    pub bytes_written: u64,
    /// Temporary output files that could not be removed (H-45/A3). Omitted
    /// from the report unless nonzero so default output is unchanged.
    #[serde(skip_serializing_if = "is_zero")]
    pub cleanup_failed: usize,
    /// Number of scanned extents.
    pub extents: usize,
    /// Total bytes in scanned extents.
    pub bytes_in_extents: u64,
}

impl ScanStats {
    /// The counters known before any candidate is carved.
    fn for_plan(plan: &ScanPlan, candidates: usize) -> Self {
        Self {
            candidates,
            extents: plan.extents.len(),
            bytes_in_extents: plan.bytes_in_extents,
            ..Self::default()
        }
    }
}

/// Configuration/data structure.
#[derive(Debug, Clone, Serialize)]
pub struct ScanReport {
    /// Report schema version; 2 is the current shape.
    pub schema_version: u8,
    /// Tool name (legacy field).
    pub tool: String,
    /// Tool version/build information.
    pub tool_info: ToolInfo,
    /// Input image path (legacy field).
    pub image: String,
    /// Input image metadata.
    pub input: InputInfo,
    /// Input image size in bytes (legacy field).
    pub image_size: u64,
    /// Detected filesystem summary (legacy field).
    pub filesystem: Option<FsInfo>,
    /// Scan mode (raw or filesystem-aware).
    pub mode: String,
    /// Output directory path.
    pub output_dir: String,
    /// Command-line arguments used for the run.
    pub argv: Vec<String>,
    /// Effective scan options.
    pub options: ReportOptions,
    /// Case identifier, if provided.
    pub case_id: Option<String>,
    /// Examiner name, if provided.
    pub examiner: Option<String>,
    /// ISO-8601 UTC timestamp.
    pub started_at: String,
    /// Scan start time as Unix seconds.
    pub started_at_unix: u64,
    /// Scan duration in milliseconds.
    pub duration_ms: u64,
    /// Bytes scanned.
    pub bytes_scanned: u64,
    /// Scan throughput in MiB/s.
    pub throughput_mib_s: f64,
    /// Aggregate scan statistics.
    pub stats: ScanStats,
    /// Every detected volume with a `scanned` flag (A-07).
    pub volumes: Vec<VolumeSummary>,
    /// Top-level image regions with a `scanned` flag (A-07).
    pub regions: Vec<crate::fs::Region>,
    /// Byte ranges that could not be read from the source (H-22).
    pub unreadable_regions: Vec<UnreadableRegion>,
    /// Warnings emitted during scan.
    pub warnings: Vec<Warning>,
    /// Contained panics, with the source offset and file type of the work item
    /// that caused them. Work on other candidates continues.
    pub internal_errors: Vec<InternalError>,
    /// True when a wall-clock budget stopped the scan; work-unit limits do
    /// not set this flag because their results are deterministic.
    pub nondeterministic_stop: bool,
    /// True when SIGINT/Ctrl-C requested a cooperative stop (H-28).
    pub interrupted: bool,
    /// Carved file records.
    pub files: Vec<CarvedFile>,
}

#[derive(Debug, Clone)]
struct Candidate {
    offset: u64,
    extent_end: u64,
    extent_id: usize,
    kind: FileType,
}

#[derive(Debug, Clone)]
struct Task {
    start: u64,
    scan_len: u64,
    read_len: u64,
    extent_end: u64,
    extent_id: usize,
}

struct Progress {
    total: u64,
    done: AtomicU64,
    /// Header hits found so far; shown on the status line, never read by the
    /// scan itself.
    hits: AtomicU64,
    /// Bytes of finished chunk reads, credited as each chunk completes. `done`
    /// is only credited once per batch, so a short image would sit at 0 until
    /// the end. Display only: it never feeds `bytes_scanned`.
    live: AtomicU64,
}

impl Progress {
    fn new(total: u64) -> Self {
        Self {
            total,
            done: AtomicU64::new(0),
            hits: AtomicU64::new(0),
            live: AtomicU64::new(0),
        }
    }

    /// What the status line shows as done.
    fn shown(&self) -> u64 {
        self.done
            .load(Ordering::Relaxed)
            .max(self.live.load(Ordering::Relaxed))
    }
}

/// Show `progress` on the status line until the returned guard is dropped.
/// The renderer reads the same atomics the scan already credits; nothing is
/// formatted or locked on the scan's side.
fn track_progress(
    progress: &Arc<Progress>,
    label: &'static str,
    unit: crate::ui::Unit,
    hits_label: Option<&'static str>,
) -> crate::ui::PhaseGuard {
    let probe = Arc::clone(progress);
    crate::ui::phase(
        crate::ui::PhaseSpec {
            label,
            unit,
            total: progress.total,
            hits_label,
        },
        move || crate::ui::Counters {
            done: probe.shown(),
            hits: probe.hits.load(Ordering::Relaxed),
        },
    )
}

/// How the write stage reconstructs one output from the read-only source.
#[derive(Debug, Clone)]
enum PayloadSpec {
    /// One contiguous carved range, optionally with a repair suffix appended.
    Range { offset: u64, len: u64 },
    /// A B-06 stitch: read and hash each fragment in order.
    Join { fragments: Vec<Fragment> },
}

impl PayloadSpec {
    fn ranges(&self) -> Vec<(u64, u64)> {
        match self {
            Self::Range { offset, len } => vec![(*offset, *len)],
            Self::Join { fragments } => fragments.iter().map(|f| (f.offset, f.len)).collect(),
        }
    }
}

/// Metadata for one output. H-08: no carved bytes are retained; the write
/// stage re-reads `payload` from the source and verifies the recorded digest.
struct CarvedData {
    candidate: Candidate,
    payload: PayloadSpec,
    output_len: u64,
    analysis: Analysis,
    sha256: String,
    sha256_original: Option<String>,
    repaired: bool,
    /// Dynamic repair bytes appended by the write stage (empty when unchanged).
    repair_suffix: Vec<u8>,
    /// Complete replacement bytes produced by a PNG/JPEG crop repair.
    repair_replacement: Option<Vec<u8>>,
    /// Row coverage of a successful crop repair.
    recovered_rows: Option<u32>,
    total_rows: Option<u32>,
    validation: Validation,
    validity: Validity,
    /// Trailing zero bytes removed from the salvaged prefix.
    tail_trimmed_bytes: u64,
    validation_notes: Vec<String>,
    /// Contiguous bytes from offset zero whose content was actually checked.
    validated_bytes: u64,
    validation_checks: Vec<ValidationCheck>,
    /// Set only for B-06 stitched output (also used for reporting).
    fragments: Vec<Fragment>,
    checks: Option<u64>,
    confidence: Option<u8>,
    alternatives: Option<u64>,
    /// H-30: filled only for a PNG CRC-guided stitch.
    join: Option<JoinEvidence>,
    join_alternatives: Option<Vec<JoinAlternative>>,
}

/// Result of the optional B-06 stage (H-29).
struct FragmentResult {
    files: Vec<CarvedData>,
    /// True only when the wall-clock safety net truncated the stage; the
    /// deterministic work-unit budget does not make a run nondeterministic.
    nondeterministic_stop: bool,
}

enum CarveOutcome {
    Carved(Box<CarvedData>),
    InternalError {
        offset: u64,
        kind: FileType,
        message: String,
    },
    Rejected(String),
    SkippedBudget {
        offset: u64,
        kind: FileType,
        needed: u64,
    },
    WorkLimit {
        offset: u64,
        kind: FileType,
        examined: u64,
        limit: u64,
    },
    TimeLimit,
    TooSmall(u64),
    LowScore {
        offset: u64,
        kind: FileType,
        score: u8,
    },
    NotComplete,
    TooLargeTruncated {
        offset: u64,
        kind: FileType,
        size: u64,
    },
}

/// Inputs describing what to scan and where to write carved files.
pub struct ScanInput<'a> {
    /// Read-only access to the image bytes.
    pub source: &'a dyn ImageSource,
    /// Name used for reporting and display (`-` for stdin).
    pub image: &'a str,
    /// Snapshot of all backing files, when the source has them on disk.
    pub image_identity: Option<&'a crate::io::SourceIdentity>,
    /// Total image size in bytes.
    pub image_len: u64,
    /// Selected filesystem volumes to scan (empty when not filesystem-aware).
    pub volumes: &'a [FsInfo],
    /// Additional raw ranges (e.g. gaps added by `--include-gaps`).
    pub extra_extents: &'a [Extent],
    /// Directory where carved files are written.
    pub out_dir: &'a Path,
    /// Byte ranges reported unreadable by the source reader (H-22).
    pub unreadable_regions: &'a RegionLog,
    /// Drop outputs that intersect an unreadable range instead of zero-filling.
    pub skip_unreadable: bool,
    /// Cooperative interrupt state installed by the CLI (H-28). Library
    /// callers that do not install a handler pass `None`.
    pub interrupt: Option<Interrupt>,
}

fn validate_scan_options(opts: &ScanOptions) -> Result<()> {
    if opts.types.is_empty() {
        bail!("no file types selected");
    }
    if opts.max_size < 64 {
        bail!("--max-size must be at least 64 bytes");
    }
    if opts.max_truncated_size < 64 {
        bail!("--max-truncated-size must be at least 64 bytes");
    }
    if opts.chunk_size < 64 * 1024 {
        bail!("--chunk-size must be at least 64 KiB");
    }
    if opts.max_memory < 16 * 1024 * 1024 {
        bail!("--max-memory must be at least 16 MiB");
    }
    if opts.fragment_recovery {
        if opts.max_gap == 0 {
            bail!("--max-gap must be at least 1 cluster");
        }
        if opts.max_frag_candidates == 0 {
            bail!("--max-frag-candidates must be at least 1");
        }
        if opts.frag_time_limit.is_zero() {
            bail!("--frag-time-limit must be at least 1 millisecond");
        }
        if !(DEFAULT_MAX_FRAGMENTS..=MAX_FRAGMENTS_LIMIT).contains(&opts.max_fragments) {
            bail!(
                "--max-fragments must be between {DEFAULT_MAX_FRAGMENTS} and {MAX_FRAGMENTS_LIMIT}"
            );
        }
        if opts.max_fragments > DEFAULT_MAX_FRAGMENTS && opts.validate != ValidationMode::Decode {
            bail!("--max-fragments above {DEFAULT_MAX_FRAGMENTS} requires --validate decode");
        }
    }
    Ok(())
}

#[cfg(not(feature = "test-hooks"))]
#[inline(always)]
fn apply_test_panic_offset() {}

#[cfg(feature = "test-hooks")]
fn apply_test_panic_offset() {
    if let Ok(value) = std::env::var("LAZARE_TEST_PANIC_AT_OFFSET") {
        if let Ok(offset) = value.parse::<u64>() {
            set_test_panic_at_offset(offset);
        }
    }
}

struct ScanPlan {
    mode: ScanMode,
    extents: Vec<Extent>,
    bytes_in_extents: u64,
}

fn prepare_scan_plan(
    opts: &ScanOptions,
    volumes: &[FsInfo],
    extra_extents: &[Extent],
    image_len: u64,
) -> Result<ScanPlan> {
    let (mode, extents) = plan_extents(opts.mode, volumes, extra_extents, image_len)?;
    // Extents are disjoint and clamped to `image_len`, so this sum cannot
    // exceed the (u64) image length. It replaces the old per-task sum without
    // materialising a task for every chunk of a declared-size extent.
    let bytes_in_extents = extents
        .iter()
        .fold(0u64, |sum, e| sum.saturating_add(e.len));
    Ok(ScanPlan {
        mode,
        extents,
        bytes_in_extents,
    })
}

/// H-12b: a lazy view of the work implied by resolved extents. No allocation
/// is proportional to a container-declared logical size.
#[derive(Debug, Clone, Copy)]
struct TaskPlan<'a> {
    extents: &'a [Extent],
    chunk_size: u64,
}

/// Shared inputs for the header-candidate discovery workers.
struct CandidateScanCtx<'a> {
    source: &'a dyn ImageSource,
    types: &'a [FileType],
    opts: &'a ScanOptions,
    volumes: &'a [FsInfo],
    stop: &'a Stop,
}

impl<'a> TaskPlan<'a> {
    fn new(extents: &'a [Extent], chunk_size: u64) -> Self {
        Self {
            extents,
            chunk_size,
        }
    }

    fn iter(self) -> TaskIter<'a> {
        TaskIter {
            extents: self.extents,
            extent_id: 0,
            offset: 0,
            end: 0,
            chunk_size: self.chunk_size,
        }
    }
}

/// H-12b: yields one chunk at a time. The caller checks the stop state before
/// each bounded batch, so planning itself remains bounded and cooperative.
struct TaskIter<'a> {
    extents: &'a [Extent],
    extent_id: usize,
    offset: u64,
    end: u64,
    chunk_size: u64,
}

impl Iterator for TaskIter<'_> {
    type Item = Task;

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            if self.offset >= self.end {
                let extent = *self.extents.get(self.extent_id)?;
                self.extent_id += 1;
                self.offset = extent.offset;
                self.end = extent.end();
                continue;
            }
            let remaining = self.end - self.offset;
            let scan_len = self.chunk_size.min(remaining);
            let read_len = scan_len.saturating_add(16).min(remaining);
            let task = Task {
                start: self.offset,
                scan_len,
                read_len,
                extent_end: self.end,
                extent_id: self.extent_id - 1,
            };
            self.offset = self.offset.saturating_add(scan_len);
            return Some(task);
        }
    }
}

fn worker_pool(threads: usize) -> Result<(usize, rayon::ThreadPool)> {
    let thread_count = if threads == 0 {
        std::thread::available_parallelism().map_or(4, std::num::NonZero::get)
    } else {
        threads
    };
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(thread_count.max(1))
        .build()
        .context("cannot build worker pool")?;
    Ok((thread_count, pool))
}

/// H-09/H-38: the deterministic candidate limit warning, emitted by the caller
/// so the discovery helper stays within the argument and line lint limits.
fn candidate_limit_warning(opts: &ScanOptions) -> Warning {
    Warning::new(
        "CANDIDATE_LIMIT",
        format!(
            "candidate work limit {} reached; additional header candidates were not evaluated",
            effective_max_candidates(opts)
        ),
    )
}

/// The settings that decide which candidates discovery finds.
fn session_discovery(
    opts: &ScanOptions,
    volumes: &[FsInfo],
    plan: &ScanPlan,
) -> crate::session::Discovery {
    let mut types: Vec<String> = opts
        .types
        .iter()
        .map(|kind| crate::session::kind_name(*kind))
        .collect();
    types.sort();
    types.dedup();
    crate::session::Discovery {
        mode: plan.mode.as_str().to_string(),
        types,
        align: format!("{:?}", opts.align),
        chunk_size: opts.chunk_size,
        max_candidates: effective_max_candidates(opts),
        extents: plan.extents.iter().map(|e| (e.offset, e.len)).collect(),
        volumes: volumes
            .iter()
            .map(|v| crate::session::VolumeKey {
                offset: v.offset,
                length: v.length,
                cluster_size: v.cluster_size,
                cluster_base: cluster_base(v),
            })
            .collect(),
    }
}

/// What the discovery stage hands to carving: the candidates and the progress
/// of the header search, which is `None` when the candidates came from a saved
/// session and no image bytes were read to find them.
type Discovered = (Vec<Candidate>, Option<Arc<Progress>>);

/// Everything the discovery stage needs from `run_scan`.
struct DiscoveryRun<'a> {
    input: &'a ScanInput<'a>,
    opts: &'a ScanOptions,
    ctx: &'a ScanContext,
    plan: &'a ScanPlan,
    pool: &'a rayon::ThreadPool,
    stop: &'a Stop,
    budget: &'a Arc<MemoryBudget>,
}

/// Output directory, plan, worker pool and memory budget of one scan.
struct ScanSetup {
    plan: ScanPlan,
    thread_count: usize,
    pool: rayon::ThreadPool,
    budget: Arc<MemoryBudget>,
}

/// Prepare everything a scan needs before it reads the image.
fn setup_scan(
    input: &ScanInput<'_>,
    opts: &ScanOptions,
    warnings: &mut Vec<Warning>,
) -> Result<ScanSetup> {
    prepare_output_dir(input.out_dir, opts.force)?;
    if let Some(warning) = insecure_output_dir_warning(input.out_dir) {
        warnings.push(warning);
    }
    let plan = prepare_scan_plan(opts, input.volumes, input.extra_extents, input.image_len)?;
    let (thread_count, pool) = worker_pool(opts.threads)?;
    // H-49/Q21: container readers may retain decoded chunks; size that cache
    // from the worker count and charge the applied bytes to `--max-memory`
    // before the working-memory pool exists.
    input
        .source
        .set_cache_bytes(container_cache_bytes(thread_count, opts.max_memory));
    let cache_charge = input.source.cache_bytes().min(opts.max_memory);
    let budget = Arc::new(MemoryBudget::new(
        opts.max_memory.saturating_sub(cache_charge),
    ));
    Ok(ScanSetup {
        plan,
        thread_count,
        pool,
        budget,
    })
}

/// Find the header candidates, or load them from a saved session, and save
/// them when asked. A candidate-limit hit is reported here as a warning.
fn discover_candidates(run: DiscoveryRun<'_>, warnings: &mut Vec<Warning>) -> Result<Discovered> {
    let DiscoveryRun {
        input,
        opts,
        ctx,
        plan,
        pool,
        stop,
        budget,
    } = run;
    let discovery = session_discovery(opts, input.volumes, plan);
    let resumed = ctx.session.resume.is_some();
    let (candidates, progress, candidate_limit_hit) = if let Some(path) = &ctx.session.resume {
        let loaded = crate::session::load(path, input.source, input.image_len, &discovery)?;
        let candidates = resumed_candidates(path, &loaded.candidates);
        warnings.push(resumed_warning(path, candidates.len(), plan));
        (candidates, None, loaded.candidate_limit_hit)
    } else {
        let (candidates, progress, hit) =
            find_scan_candidates(input.source, plan, opts, input.volumes, pool, stop, budget)?;
        (candidates, Some(progress), hit)
    };
    if candidate_limit_hit {
        warnings.push(candidate_limit_warning(opts));
    }
    if let Some(path) = ctx.session.save.as_ref().filter(|_| !resumed) {
        warnings.extend(save_session(
            path,
            SessionSave {
                source: input.source,
                image_len: input.image_len,
                discovery: &discovery,
                candidates: &candidates,
                candidate_limit_hit,
                complete: !stop.check(),
            },
        ));
    }
    Ok((candidates, progress))
}

/// The candidates of a validated session, in the order a fresh scan produces.
fn resumed_candidates(path: &Path, saved: &[crate::session::SessionCandidate]) -> Vec<Candidate> {
    let mut candidates: Vec<Candidate> = saved
        .iter()
        .map(|c| Candidate {
            offset: c.offset,
            extent_end: c.extent_end,
            extent_id: c.extent_id,
            kind: c.kind,
        })
        .collect();
    candidates.sort_by_key(|c| (c.offset, c.kind as u8));
    candidates.dedup_by(|a, b| a.offset == b.offset && a.kind == b.kind);
    crate::ui::info(format_args!(
        "resumed {} header candidate(s) from {} (discovery skipped)",
        candidates.len(),
        path.display()
    ));
    announce_signature_matches(&candidates);
    candidates
}

fn resumed_warning(path: &Path, count: usize, plan: &ScanPlan) -> Warning {
    Warning::new(
        "SESSION_RESUMED",
        format!(
            "header discovery was skipped: {count} candidate(s) were loaded from {} and checked against the image; the run that saved them covered {} of planned extents",
            path.display(),
            human_size(plan.bytes_in_extents)
        ),
    )
}

struct SessionSave<'a> {
    source: &'a dyn ImageSource,
    image_len: u64,
    discovery: &'a crate::session::Discovery,
    candidates: &'a [Candidate],
    candidate_limit_hit: bool,
    complete: bool,
}

/// Write the session file; a failure or an unfinished discovery is reported
/// as a warning rather than discarding the scan that already ran.
fn save_session(path: &Path, save: SessionSave<'_>) -> Option<Warning> {
    if !save.complete {
        return Some(Warning::new(
            "SESSION_NOT_SAVED",
            "header discovery was cut short, so its result is not a complete session and was not saved",
        ));
    }
    let entries: Vec<crate::session::SessionCandidate> = save
        .candidates
        .iter()
        .map(|c| crate::session::SessionCandidate {
            offset: c.offset,
            extent_end: c.extent_end,
            extent_id: c.extent_id,
            kind: c.kind,
        })
        .collect();
    match crate::session::save(
        path,
        save.source,
        save.image_len,
        save.discovery,
        &entries,
        save.candidate_limit_hit,
    ) {
        Ok(()) => {
            crate::ui::info(format_args!(
                "session saved: {} header candidate(s) in {} (resume with --resume)",
                entries.len(),
                path.display()
            ));
            None
        }
        Err(error) => Some(Warning::new(
            "SESSION_NOT_SAVED",
            format!("cannot write the session to {}: {error:#}", path.display()),
        )),
    }
}

fn find_scan_candidates(
    source: &dyn ImageSource,
    plan: &ScanPlan,
    opts: &ScanOptions,
    volumes: &[FsInfo],
    pool: &rayon::ThreadPool,
    stop: &Stop,
    budget: &MemoryBudget,
) -> Result<(Vec<Candidate>, Arc<Progress>, bool)> {
    let task_plan = TaskPlan::new(&plan.extents, opts.chunk_size);
    let scan_progress = Arc::new(Progress::new(plan.bytes_in_extents));
    crate::ui::info(format_args!(
        "scanning {} in {} extent(s)",
        human_size(plan.bytes_in_extents),
        plan.extents.len()
    ));
    let scan_phase = track_progress(
        &scan_progress,
        "Scanning",
        crate::ui::Unit::Bytes,
        Some("candidates"),
    );
    let find_ctx = CandidateScanCtx {
        source,
        types: &opts.types,
        opts,
        volumes,
        stop,
    };
    // H-38: the combined count/scan pass keeps at most SCAN_HITS_PER_TASK
    // candidates per task for one batch. Charge the worst-case list memory to
    // the same permit pool as the carve stage (the guard is released before
    // carving starts).
    let hits_reserve =
        (SCAN_TASK_BATCH * SCAN_HITS_PER_TASK * std::mem::size_of::<Candidate>()) as u64;
    let _hits_guard = BudgetGuard::reserve(budget, hits_reserve, "buffering candidate hit lists")?;
    let (mut candidates, candidate_limit_hit) =
        find_candidates(&find_ctx, task_plan, &scan_progress, pool)?;
    candidates.sort_by_key(|c| (c.offset, c.kind as u8));
    candidates.dedup_by(|a, b| a.offset == b.offset && a.kind == b.kind);
    drop(scan_phase);
    crate::ui::info(format_args!(
        "scan finished: {} header candidate(s)",
        candidates.len()
    ));
    announce_signature_matches(&candidates);
    Ok((candidates, scan_progress, candidate_limit_hit))
}

fn carve_candidates(
    source: &dyn ImageSource,
    candidates: &[Candidate],
    opts: &ScanOptions,
    thread_count: usize,
    pool: &rayon::ThreadPool,
    stop: &Stop,
    budget: Arc<MemoryBudget>,
) -> Result<(Vec<CarveOutcome>, Arc<MemoryBudget>)> {
    let carve_progress = Arc::new(Progress::new(candidates.len() as u64));
    crate::ui::info(format_args!("carving {} candidate(s)", candidates.len()));
    let carve_phase = track_progress(&carve_progress, "Carving", crate::ui::Unit::Items, None);
    let mut outcomes = Vec::with_capacity(candidates.len());
    // Batching is only a scheduling aid now: the budget itself bounds
    // concurrent buffers. A fixed multiple of the thread count keeps result
    // order deterministic (`par_iter().collect()` preserves input order).
    let batch_size = thread_count.max(1).saturating_mul(4);
    for batch in candidates.chunks(batch_size.max(1)) {
        if stop.check() {
            break;
        }
        let mut batch_out = carve_batch(source, batch, opts, &budget, pool, &carve_progress, stop)?;
        outcomes.append(&mut batch_out);
    }
    drop(carve_phase);
    Ok((outcomes, budget))
}

fn snapshot_unreadable_regions(regions: &RegionLog) -> Vec<UnreadableRegion> {
    match regions.lock() {
        Ok(regions) => regions.clone(),
        Err(_) => Vec::new(),
    }
}

/// Unreadable regions sorted by offset, with the running maximum end offset.
///
/// `RegionLog` records ranges in read-completion order, so the snapshot can be
/// unsorted and overlapping. A prefix maximum makes "does any region overlap
/// this span?" a binary search even when a long earlier region is followed by
/// a short later one (H-42/P17).
struct UnreadableIndex {
    regions: Vec<UnreadableRegion>,
    prefix_max_end: Vec<u64>,
}

impl UnreadableIndex {
    fn new(regions: &[UnreadableRegion]) -> Self {
        let mut regions = regions.to_vec();
        regions.sort_unstable_by_key(|region| (region.offset, region.len));
        let mut prefix_max_end = Vec::with_capacity(regions.len());
        let mut max_end = 0u64;
        for region in &regions {
            max_end = max_end.max(region.offset.saturating_add(region.len));
            prefix_max_end.push(max_end);
        }
        Self {
            regions,
            prefix_max_end,
        }
    }

    /// Return one region that intersects `[start, end)`, or `None`.
    fn overlapping(&self, start: u64, end: u64) -> Option<&UnreadableRegion> {
        if start >= end {
            return None;
        }
        // First index whose prefix maximum end is past `start`. All earlier
        // regions end at or before `start`; a later region cannot start before
        // this one ends. That makes the check below sufficient.
        let index = self.prefix_max_end.partition_point(|&max| max <= start);
        let region = self.regions.get(index)?;
        (region.offset < end).then_some(region)
    }
}

fn apply_unreadable_regions(
    kept: &mut Vec<CarvedData>,
    unreadable_snapshot: &[UnreadableRegion],
    skip_unreadable: bool,
    stats: &mut ScanStats,
    warnings: &mut Vec<Warning>,
) {
    // H-22: zero-filled bytes are not evidence.  Mark (or, under `skip`, drop)
    // every output that intersects a region the source could not read.
    if unreadable_snapshot.is_empty() {
        return;
    }
    let index = UnreadableIndex::new(unreadable_snapshot);
    let mut skipped = Vec::new();
    for (idx, data) in kept.iter_mut().enumerate() {
        let overlapping = data
            .payload
            .ranges()
            .iter()
            .find_map(|&(start, len)| index.overlapping(start, start.saturating_add(len)));
        if let Some(region) = overlapping {
            if skip_unreadable {
                skipped.push(idx);
            } else {
                let note = format!(
                    "output overlaps unreadable region at byte {} ({} bytes): not verified",
                    region.offset, region.len
                );
                data.validation = Validation::Partial;
                data.validity =
                    Validity::from_legacy(data.validation, data.analysis.status(data.repaired));
                data.validated_bytes = 0;
                data.validation_checks.push(ValidationCheck::new(
                    "overlaps_unreadable_region",
                    Some(false),
                    note.clone(),
                ));
                data.validation_notes.push(note);
            }
        }
    }
    if !skip_unreadable || skipped.is_empty() {
        return;
    }
    let count = skipped.len();
    for idx in skipped.into_iter().rev() {
        let removed = kept.remove(idx);
        stats.rejected = stats.rejected.saturating_add(1);
        warnings.push(Warning::new(
            "CANDIDATE_SKIPPED_UNREADABLE",
            format!(
                "candidate at byte {} was skipped because it overlaps an unreadable region",
                removed.candidate.offset
            ),
        ));
    }
    if count > 0 {
        // Keep the warning list deterministic: one warning per skipped
        // candidate is useful in verbose runs but noisy otherwise.
        warnings.dedup_by(|a, b| a.code == b.code && a.message == b.message);
    }
}

/// `-vv`: one line per header hit, from the sorted candidate list after the
/// scan, never from inside the parallel loop.
fn announce_signature_matches(candidates: &[Candidate]) {
    if !crate::ui::debug_enabled() {
        return;
    }
    for candidate in candidates {
        crate::ui::debug(format_args!(
            "signature match: {} header at offset {} (0x{:x})",
            candidate.kind.label(),
            candidate.offset,
            candidate.offset
        ));
    }
}

/// The UI's view of one published file.
fn ui_finding(record: &CarvedFile) -> crate::ui::Finding {
    crate::ui::Finding {
        kind: record.file_type.label().to_string(),
        offset: record.offset,
        size: record.size,
        validity: record.validity.as_str().to_string(),
        path: record.path.clone(),
    }
}

fn update_output_stats(stats: &mut ScanStats, files: &[CarvedFile]) {
    stats.carved = files.len();
    stats.truncated = files
        .iter()
        .filter(|f| f.status != Status::Complete)
        .count();
    stats.repaired = files.iter().filter(|f| f.repaired).count();
    stats.bytes_written = files.iter().map(|f| f.size).sum();
}

fn finish_scan_warnings(
    stop: &Stop,
    fragment_nondeterministic: bool,
    internal_errors: &[InternalError],
    stats: &mut ScanStats,
    warnings: &mut Vec<Warning>,
) -> (bool, bool) {
    if stop.expired() && !warnings.iter().any(|w| w.code == "TIME_LIMIT") {
        warnings.push(Warning::new(
            "TIME_LIMIT",
            "scan exceeded --time-budget; stopped early with a partial report",
        ));
    }
    let interrupted = stop.interrupted();
    if interrupted && !warnings.iter().any(|w| w.code == "INTERRUPTED") {
        warnings.push(Warning::new(
            "INTERRUPTED",
            "SIGINT requested a cooperative stop; the report is partial",
        ));
    }
    let nondeterministic_stop =
        fragment_nondeterministic || warnings.iter().any(|w| w.code == "TIME_LIMIT");
    stats.internal_errors = internal_errors.len();
    if !internal_errors.is_empty() {
        warnings.push(Warning::new(
            "CANDIDATE_PANIC",
            format!(
                "{} candidate or fragment-join panic(s) were contained; affected work items were skipped",
                internal_errors.len()
            ),
        ));
    }
    (interrupted, nondeterministic_stop)
}

fn scan_throughput(
    t0: Instant,
    stop: &Stop,
    scan_progress: Option<&Progress>,
    total_to_scan: u64,
) -> (Duration, u64, f64) {
    let elapsed = t0.elapsed();
    let Some(scan_progress) = scan_progress else {
        // A resumed run read no image bytes to find its candidates; the
        // SESSION_RESUMED warning says where its coverage came from.
        return (elapsed, 0, 0.0);
    };
    // A SIGINT or an expired wall-clock budget can stop the scan pass. Report
    // only finished scan tasks in that case; an in-flight chunk is a lower
    // bound rather than claiming the whole image was read (H-34). A run that
    // completes the scan pass still reports full coverage even if a later
    // stage (carving, fragment recovery, writing) is cut short.
    let stopped_early = stop.interrupted() || stop.expired();
    let bytes_scanned = if stopped_early {
        scan_progress
            .done
            .load(Ordering::Relaxed)
            .min(total_to_scan)
    } else {
        total_to_scan
    };
    let throughput = if elapsed.as_secs_f64() > 0.0 {
        bytes_scanned as f64 / elapsed.as_secs_f64() / (1024.0 * 1024.0)
    } else {
        0.0
    };
    (elapsed, bytes_scanned, throughput)
}

/// Inputs to the final report assembly, grouped for H-22 without changing the
/// order in which report fields and warnings are produced.
struct ScanReportAssembly<'a> {
    started: u64,
    elapsed: Duration,
    bytes_scanned: u64,
    throughput: f64,
    image: &'a str,
    image_len: u64,
    input: InputInfo,
    mode: ScanMode,
    out_dir: &'a Path,
    ctx: &'a ScanContext,
    opts: &'a ScanOptions,
    volumes: &'a [FsInfo],
    unreadable_snapshot: Vec<UnreadableRegion>,
    warnings: Vec<Warning>,
    internal_errors: Vec<InternalError>,
    nondeterministic_stop: bool,
    interrupted: bool,
    files: Vec<CarvedFile>,
    stats: ScanStats,
}

fn assemble_scan_report(assembly: ScanReportAssembly<'_>) -> ScanReport {
    let ScanReportAssembly {
        started,
        elapsed,
        bytes_scanned,
        throughput,
        image,
        image_len,
        input,
        mode,
        out_dir,
        ctx,
        opts,
        volumes,
        unreadable_snapshot,
        warnings,
        internal_errors,
        nondeterministic_stop,
        interrupted,
        files,
        stats,
    } = assembly;
    ScanReport {
        schema_version: SCHEMA_VERSION,
        tool: format!("Lazare {}", env!("CARGO_PKG_VERSION")),
        tool_info: ToolInfo::current(),
        image: image.to_string(),
        input,
        image_size: image_len,
        filesystem: volumes.first().cloned(),
        mode: mode.as_str().to_string(),
        output_dir: out_dir.display().to_string(),
        argv: ctx.argv.clone(),
        options: opts.report_options(),
        case_id: ctx.case_id.clone(),
        examiner: ctx.examiner.clone(),
        started_at: crate::util::iso8601_utc(started),
        started_at_unix: started,
        duration_ms: elapsed.as_millis() as u64,
        bytes_scanned,
        throughput_mib_s: throughput,
        stats,
        volumes: volumes
            .iter()
            .enumerate()
            .map(|(i, fs)| VolumeSummary::from_fs(i + 1, fs, true))
            .collect(),
        regions: Vec::new(),
        unreadable_regions: unreadable_snapshot,
        warnings: aggregate_warnings(warnings),
        internal_errors,
        nondeterministic_stop,
        interrupted,
        files,
    }
}

/// Scan an image and write carved files plus a report.
///
/// `input.volumes` are the selected filesystem volumes to scan (empty when the
/// scan is not filesystem-aware); `input.extra_extents` are additional raw
/// ranges (gaps / unsupported partitions added by `--include-gaps`).
pub fn run_scan(
    input: &ScanInput<'_>,
    opts: &ScanOptions,
    ctx: &ScanContext,
) -> Result<ScanReport> {
    validate_scan_options(opts)?;
    let interrupt = input.interrupt.clone();
    let ScanInput {
        source,
        image,
        image_identity,
        image_len,
        volumes,
        extra_extents: _,
        out_dir,
        unreadable_regions,
        skip_unreadable,
        interrupt: _,
    } = *input;
    let started = unix_timestamp();
    let t0 = Instant::now();
    let stop = Stop::new(t0, opts.time_budget, interrupt);
    let mut warnings = Vec::new();
    let mut internal_errors = Vec::new();
    apply_test_panic_offset();
    let ScanSetup {
        plan,
        thread_count,
        pool,
        budget,
    } = setup_scan(input, opts, &mut warnings)?;
    let (candidates, scan_progress) = discover_candidates(
        DiscoveryRun {
            input,
            opts,
            ctx,
            plan: &plan,
            pool: &pool,
            stop: &stop,
            budget: &budget,
        },
        &mut warnings,
    )?;
    let mut stats = ScanStats::for_plan(&plan, candidates.len());
    let (outcomes, budget) = carve_candidates(
        source,
        &candidates,
        opts,
        thread_count,
        &pool,
        &stop,
        budget,
    )?;
    // Postfilter works on descriptors only; no carved bytes are retained.
    let mut kept = postfilter(
        outcomes,
        opts,
        &mut stats,
        &mut warnings,
        &mut internal_errors,
    );
    let mut fragment_nondeterministic = false;
    if opts.fragment_recovery {
        let fragment_ctx = FragmentRecoveryCtx {
            source,
            candidates: &candidates,
            extents: &plan.extents,
            volumes,
            opts,
            budget: &budget,
            stop: &stop,
        };
        let fragments =
            recover_fragments(&fragment_ctx, kept, &mut warnings, &mut internal_errors)?;
        kept = fragments.files;
        fragment_nondeterministic = fragments.nondeterministic_stop;
    }
    let unreadable_snapshot = snapshot_unreadable_regions(unreadable_regions);
    apply_unreadable_regions(
        &mut kept,
        &unreadable_snapshot,
        skip_unreadable,
        &mut stats,
        &mut warnings,
    );
    let write_ctx = WriteCtx(
        source, out_dir, &kept, volumes, plan.mode, opts, &budget, &stop, &pool,
    );
    let files = publish_scan_outputs(write_ctx, &mut stats, &mut warnings)?;
    let (interrupted, nondeterministic_stop) = finish_scan_warnings(
        &stop,
        fragment_nondeterministic,
        &internal_errors,
        &mut stats,
        &mut warnings,
    );
    let (elapsed, bytes_scanned, throughput) =
        scan_throughput(t0, &stop, scan_progress.as_deref(), plan.bytes_in_extents);
    let input_info = build_input_info(image, image_len, image_identity, ctx);
    push_input_warnings(&input_info, &mut warnings);
    Ok(assemble_scan_report(ScanReportAssembly {
        started,
        elapsed,
        bytes_scanned,
        throughput,
        image,
        image_len,
        input: input_info,
        mode: plan.mode,
        out_dir,
        ctx,
        opts,
        volumes,
        unreadable_snapshot,
        warnings,
        internal_errors,
        nondeterministic_stop,
        interrupted,
        files,
        stats,
    }))
}

/// Build the schema-valid report left behind when a read-error `abort` stops
/// the scan. It intentionally contains no carved files: work stopped before a
/// complete candidate set could be produced.
pub fn partial_report(
    input: &ScanInput<'_>,
    opts: &ScanOptions,
    ctx: &ScanContext,
    warnings: Vec<Warning>,
) -> ScanReport {
    let started = unix_timestamp();
    let unreadable_regions = match input.unreadable_regions.lock() {
        Ok(regions) => regions.clone(),
        Err(_) => Vec::new(),
    };
    let mut warnings = warnings;
    let interrupted = input.interrupt.as_ref().is_some_and(Interrupt::requested);
    if interrupted && !warnings.iter().any(|w| w.code == "INTERRUPTED") {
        warnings.push(Warning::new(
            "INTERRUPTED",
            "SIGINT requested a cooperative stop; the report is partial",
        ));
    }
    let input_info = build_input_info(input.image, input.image_len, input.image_identity, ctx);
    if input_info.unchanged == Some(false) {
        warnings.push(Warning::new(
            "IMAGE_MODIFIED",
            "source image size or mtime changed during the scan",
        ));
    }
    let mode = if opts.mode == ScanMode::Auto && input.volumes.is_empty() {
        ScanMode::Raw
    } else {
        opts.mode
    };
    ScanReport {
        schema_version: SCHEMA_VERSION,
        tool: format!("Lazare {}", env!("CARGO_PKG_VERSION")),
        tool_info: ToolInfo::current(),
        image: input.image.to_string(),
        input: input_info,
        image_size: input.image_len,
        filesystem: input.volumes.first().cloned(),
        mode: mode.as_str().to_string(),
        output_dir: input.out_dir.display().to_string(),
        argv: ctx.argv.clone(),
        options: opts.report_options(),
        case_id: ctx.case_id.clone(),
        examiner: ctx.examiner.clone(),
        started_at: crate::util::iso8601_utc(started),
        started_at_unix: started,
        duration_ms: 0,
        bytes_scanned: 0,
        throughput_mib_s: 0.0,
        stats: ScanStats::default(),
        volumes: input
            .volumes
            .iter()
            .enumerate()
            .map(|(i, fs)| VolumeSummary::from_fs(i + 1, fs, true))
            .collect(),
        regions: Vec::new(),
        unreadable_regions,
        warnings,
        internal_errors: Vec::new(),
        nondeterministic_stop: false,
        interrupted,
        files: Vec::new(),
    }
}

/// Resolve the exact byte extents a scan will read.
///
/// This is public because `regions[]` must be built from the same plan;
/// carving itself is unchanged by the coverage report (H-27).
pub fn plan_extents(
    mode: ScanMode,
    volumes: &[FsInfo],
    extra: &[Extent],
    image_len: u64,
) -> Result<(ScanMode, Vec<Extent>)> {
    let (resolved, mut extents) = match mode {
        ScanMode::Raw => (
            ScanMode::Raw,
            vec![Extent {
                offset: 0,
                len: image_len,
            }],
        ),
        ScanMode::Auto => {
            if volumes.is_empty() {
                (
                    ScanMode::Raw,
                    vec![Extent {
                        offset: 0,
                        len: image_len,
                    }],
                )
            } else {
                let mut all = Vec::new();
                for fs in volumes {
                    all.extend(fs.free_extents.iter().copied());
                }
                all.extend_from_slice(extra);
                (ScanMode::Unallocated, all)
            }
        }
        ScanMode::Unallocated => {
            if volumes.is_empty() {
                bail!(
                    "--mode unallocated requires a supported filesystem (FAT12/16/32, exFAT or NTFS) \
                     (use --mode raw to force)"
                );
            }
            let mut all = Vec::new();
            for fs in volumes {
                all.extend(fs.free_extents.iter().copied());
            }
            all.extend_from_slice(extra);
            (ScanMode::Unallocated, all)
        }
        ScanMode::Allocated => {
            if volumes.is_empty() {
                bail!(
                    "--mode allocated requires a supported filesystem (FAT12/16/32, exFAT or NTFS) \
                     (use --mode raw to force)"
                );
            }
            let mut all = Vec::new();
            for fs in volumes {
                all.extend(complement_extents(fs.offset, fs.length, &fs.free_extents));
            }
            all.extend_from_slice(extra);
            (ScanMode::Allocated, all)
        }
    };

    for e in &mut extents {
        let end = e.end().min(image_len);
        e.len = end.saturating_sub(e.offset);
    }
    extents.retain(|e| e.len > 0);
    Ok((resolved, merge_extents(extents)))
}

// H-22: candidate discovery groups its shared worker inputs in `CandidateScanCtx`;
// source reads, quota assignment and warning order are unchanged.
fn find_candidates(
    ctx: &CandidateScanCtx<'_>,
    task_plan: TaskPlan<'_>,
    progress: &Progress,
    pool: &rayon::ThreadPool,
) -> Result<(Vec<Candidate>, bool)> {
    if ctx.stop.check() {
        return Ok((Vec::new(), false));
    }
    let max_u64 = effective_max_candidates(ctx.opts);
    let max = usize::try_from(max_u64).unwrap_or(usize::MAX);
    let mut out = Vec::new();
    // Only the initial capacity is capped; the vector still grows to the
    // configured limit if that many candidates really exist.
    out.try_reserve_exact(max.min(SCAN_TASK_BATCH * 64))
        .context("cannot reserve candidate result vector")?;
    let mut total: u64 = 0;
    let mut hit = false;
    let mut remaining = max;
    let mut tasks = task_plan.iter();

    // H-12b: count, allocate quotas and scan one bounded batch at a time. The
    // old all-at-once version materialised one Task per chunk (about 10 MiB of
    // plan per declared TiB) before any budget could be checked. Quotas are
    // still assigned in task order, so the result is byte-for-byte identical.
    loop {
        if ctx.stop.check() {
            break;
        }
        let batch: Vec<Task> = tasks.by_ref().take(SCAN_TASK_BATCH).collect();
        if batch.is_empty() {
            break;
        }
        // H-38: one read per chunk. The combined pass records the plausible
        // header candidates and their count; quotas are still assigned in task
        // order after the parallel pass, so the selection is unchanged. A task
        // whose hit list reached the bounded cap is re-read with `scan_task`
        // after its quota is known (the two-pass fallback).
        let mut combined: Vec<BatchScan> = pool.install(|| {
            batch
                .par_iter()
                .map_init(Vec::<u8>::new, |scratch, task| {
                    let scanned = count_scan_task(ctx, task, scratch);
                    if scanned.as_ref().is_ok_and(|batch| batch.read) {
                        progress.live.fetch_add(task.scan_len, Ordering::Relaxed);
                    }
                    scanned
                })
                .collect::<Result<Vec<_>>>()
        })?;
        if ctx.stop.check() {
            // H-34: the parallel pass joined, so every `read` entry is a
            // finished chunk. Credit those bytes before the partial stop
            // instead of dropping the whole in-flight batch.
            for (task, batch) in batch.iter().zip(&combined) {
                if batch.read {
                    progress.done.fetch_add(task.scan_len, Ordering::Relaxed);
                }
            }
            break;
        }
        let counts: Vec<usize> = combined.iter().map(|batch| batch.count).collect();
        for &count in &counts {
            total = total.saturating_add(u64::try_from(count).unwrap_or(u64::MAX));
            if total > max_u64 {
                hit = true;
            }
        }
        progress.hits.store(total, Ordering::Relaxed);
        let quotas: Vec<usize> = counts
            .iter()
            .map(|&count| {
                let quota = count.min(remaining);
                remaining = remaining.saturating_sub(quota);
                quota
            })
            .collect();

        let mut fallback_scratch: Vec<u8> = Vec::new();
        for (index, ((task, quota), entry)) in batch
            .iter()
            .zip(quotas)
            .zip(combined.iter_mut())
            .enumerate()
        {
            if quota == 0 {
                // H-34: no quota remained, but the chunk read finished in the
                // combined pass, so its bytes count as scanned.
                if entry.read {
                    progress.done.fetch_add(task.scan_len, Ordering::Relaxed);
                }
                continue;
            }
            if entry.hits.len() >= quota {
                entry.hits.truncate(quota);
                progress.done.fetch_add(task.scan_len, Ordering::Relaxed);
                out.append(&mut entry.hits);
            } else if ctx.stop.check() {
                // H-34: the stop arrived after the batch joined. Credit every
                // finished read from here on; none of them is in flight.
                for (task, entry) in batch.iter().zip(combined.iter()).skip(index) {
                    if entry.read {
                        progress.done.fetch_add(task.scan_len, Ordering::Relaxed);
                    }
                }
                break;
            } else {
                let candidates = scan_task(ctx, task, progress, quota, &mut fallback_scratch)?;
                out.extend(candidates);
            }
        }
    }
    Ok((out, hit))
}

/// H-38: one chunk read that both counts plausible headers and keeps their
/// exact candidate prefix. The per-task cap bounds memory for hostile images;
/// `find_candidates` re-reads only a task whose quota exceeds its stored list.
const SCAN_HITS_PER_TASK: usize = 4096;

struct BatchScan {
    count: usize,
    hits: Vec<Candidate>,
    /// H-34/H-60: the whole chunk was header-searched. The stop path credits
    /// only these bytes; an aborted walker credits nothing.
    read: bool,
}

/// H-50: the maximal runs of non-zero 4 KiB pages of one task buffer. The page
/// scan is shared by every enabled type, so the three header passes do not
/// re-read the same zero-page layout.
struct HeaderWalker {
    runs: Vec<(usize, usize)>,
}

impl HeaderWalker {
    fn new(buf: &[u8]) -> Self {
        const PAGE: usize = 4096;
        const ZERO_PAGE: [u8; PAGE] = [0; PAGE];
        let is_zero = |start: usize, end: usize| {
            buf.get(start..end)
                .is_some_and(|p| ZERO_PAGE.get(..p.len()) == Some(p))
        };
        let mut runs = Vec::new();
        let mut page = 0usize;
        while page.saturating_mul(PAGE) < buf.len() {
            let start = page * PAGE;
            let end = (start + PAGE).min(buf.len());
            if is_zero(start, end) {
                page += 1;
                continue;
            }
            let run_start = start;
            let mut run_end = end;
            page += 1;
            while page.saturating_mul(PAGE) < buf.len() {
                let s = page * PAGE;
                let e = (s + PAGE).min(buf.len());
                if is_zero(s, e) {
                    break;
                }
                run_end = e;
                page += 1;
            }
            runs.push((run_start, run_end));
        }
        Self { runs }
    }

    /// Visit header matches in ascending offset order. None of the enabled
    /// headers contains a zero byte, so a match cannot start in, cross or
    /// touch an all-zero page; the offsets are the same as a whole-buffer
    /// search. The callback returns false to stop.
    fn for_each(&self, buf: &[u8], needle: &[u8], mut visit: impl FnMut(usize) -> bool) {
        let finder = memchr::memmem::Finder::new(needle);
        // Keep the walker correct for a future needle that does contain zero:
        // then a zero page cannot be skipped and the whole buffer is searched.
        if needle.contains(&0) {
            for rel in finder.find_iter(buf) {
                if !visit(rel) {
                    return;
                }
            }
            return;
        }
        for &(run_start, run_end) in &self.runs {
            let run = buf.get(run_start..run_end).unwrap_or_default();
            for rel in finder.find_iter(run) {
                if !visit(run_start + rel) {
                    return;
                }
            }
        }
    }
}

#[cfg(test)]
fn for_each_header(buf: &[u8], needle: &[u8], visit: impl FnMut(usize) -> bool) {
    HeaderWalker::new(buf).for_each(buf, needle, visit);
}

// H-22: the counting worker keeps chunk accounting identical; scratch reuse
// is a per-worker allocation optimization (R2-02, ADR-H15).
fn count_scan_task(
    ctx: &CandidateScanCtx<'_>,
    task: &Task,
    scratch: &mut Vec<u8>,
) -> Result<BatchScan> {
    if ctx.stop.check() {
        return Ok(BatchScan {
            count: 0,
            hits: Vec::new(),
            read: false,
        });
    }
    scratch.resize(task.read_len as usize, 0);
    read_exact_at(ctx.source, scratch, task.start)
        .with_context(|| format!("cannot read scan chunk at offset {}", task.start))?;
    let mut count = 0usize;
    let mut hits = Vec::new();
    let mut stopped = false;
    let walker = HeaderWalker::new(scratch.as_slice());
    for &kind in ctx.types {
        walker.for_each(scratch.as_slice(), kind.header(), |rel| {
            if ctx.stop.check() {
                stopped = true;
                return false;
            }
            let Some(rel) = candidate_start(kind, rel) else {
                return true;
            };
            if rel as u64 >= task.scan_len || !plausible_header(kind, scratch.as_slice(), rel) {
                return true;
            }
            let offset = task.start + rel as u64;
            if aligned(offset, ctx.opts.align, ctx.volumes) {
                count = count.saturating_add(1);
                if hits.len() < SCAN_HITS_PER_TASK {
                    hits.push(Candidate {
                        offset,
                        extent_end: task.extent_end,
                        extent_id: task.extent_id,
                        kind,
                    });
                }
            }
            true
        });
        if stopped {
            return Ok(BatchScan {
                count,
                hits,
                read: false,
            });
        }
    }
    Ok(BatchScan {
        count,
        hits,
        read: true,
    })
}

// H-22: the scanning worker keeps chunk order and panic containment
// identical; scratch reuse is a per-worker allocation optimization (R2-02).
fn scan_task(
    ctx: &CandidateScanCtx<'_>,
    task: &Task,
    progress: &Progress,
    quota: usize,
    scratch: &mut Vec<u8>,
) -> Result<Vec<Candidate>> {
    scratch.resize(task.read_len as usize, 0);
    read_exact_at(ctx.source, scratch, task.start)
        .with_context(|| format!("cannot read scan chunk at offset {}", task.start))?;
    let mut out = Vec::with_capacity(quota);
    let mut examined = task.scan_len;
    let mut stopped = false;
    let mut full = false;
    let walker = HeaderWalker::new(scratch.as_slice());
    'types: for &kind in ctx.types {
        walker.for_each(scratch.as_slice(), kind.header(), |rel| {
            if ctx.stop.check() {
                examined = (rel as u64).min(task.scan_len);
                stopped = true;
                return false;
            }
            let Some(rel) = candidate_start(kind, rel) else {
                return true;
            };
            if rel as u64 >= task.scan_len || !plausible_header(kind, scratch.as_slice(), rel) {
                return true;
            }
            let offset = task.start + rel as u64;
            if !aligned(offset, ctx.opts.align, ctx.volumes) {
                return true;
            }
            if out.len() >= quota {
                full = true;
                return false;
            }
            out.push(Candidate {
                offset,
                extent_end: task.extent_end,
                extent_id: task.extent_id,
                kind,
            });
            true
        });
        if stopped || full {
            break 'types;
        }
    }
    progress.done.fetch_add(examined, Ordering::Relaxed);
    Ok(out)
}

/// Cheap pre-filter applied before the full parser.
fn plausible_header(kind: FileType, buf: &[u8], rel: usize) -> bool {
    match kind {
        FileType::Jpeg => buf
            .get(rel + 3)
            .is_some_and(|&m| (0xC0..=0xFE).contains(&m) && m != 0xD8 && m != 0xD9),
        FileType::Pdf => {
            let Some(v) = buf.get(rel + 5..rel + 8) else {
                return false;
            };
            matches!(v, [a, b, c] if a.is_ascii_digit() && *b == b'.' && c.is_ascii_digit())
        }
        FileType::Png => true,
        FileType::Docx | FileType::Xlsx | FileType::Pptx | FileType::Zip => {
            crate::signatures::zip_plausible_header(kind, buf, rel)
        }
        FileType::Sqlite => crate::signatures::sqlite::plausible_header(buf, rel),
        FileType::Mp4 => crate::signatures::mp4::plausible_header(buf, rel),
        FileType::Rar => crate::signatures::rar::plausible_header(buf, rel),
    }
}

/// D-142: where a candidate starts, given where its header needle matched.
/// MP4's `ftyp` magic sits four bytes into the file; a match too close to the
/// buffer start belongs to the previous chunk, whose overlap scans it.
fn candidate_start(kind: FileType, needle_at: usize) -> Option<usize> {
    needle_at.checked_sub(kind.header_offset())
}

/// The volume containing `offset`, used for alignment and metadata.
fn volume_at(volumes: &[FsInfo], offset: u64) -> Option<&FsInfo> {
    volumes
        .iter()
        .find(|v| offset >= v.offset && offset < v.offset.saturating_add(v.length))
}

fn aligned(offset: u64, align: AlignMode, volumes: &[FsInfo]) -> bool {
    match align {
        AlignMode::None => true,
        AlignMode::Sector => offset % 512 == 0,
        AlignMode::Auto => match volume_at(volumes, offset) {
            Some(fs) => is_cluster_boundary(offset, fs),
            None => offset % 512 == 0,
        },
        AlignMode::Cluster => {
            volume_at(volumes, offset).is_some_and(|fs| is_cluster_boundary(offset, fs))
        }
    }
}

fn carve_batch(
    source: &dyn ImageSource,
    batch: &[Candidate],
    opts: &ScanOptions,
    budget: &MemoryBudget,
    pool: &rayon::ThreadPool,
    progress: &Progress,
    stop: &Stop,
) -> Result<Vec<CarveOutcome>> {
    pool.install(|| {
        batch
            .par_iter()
            .map_init(Vec::<u8>::new, |scratch, cand| {
                if stop.check() {
                    return Ok(CarveOutcome::TimeLimit);
                }
                let out = match catch_unwind(AssertUnwindSafe(|| {
                    carve_one(source, cand, opts, budget, stop, scratch)
                })) {
                    Ok(result) => result?,
                    Err(payload) => CarveOutcome::InternalError {
                        offset: cand.offset,
                        kind: cand.kind,
                        message: panic_message(payload.as_ref()),
                    },
                };
                progress.done.fetch_add(1, Ordering::Relaxed);
                Ok(out)
            })
            .collect()
    })
}

fn work_limit_outcome(cand: &Candidate, examined: u64, limit: u64) -> CarveOutcome {
    CarveOutcome::WorkLimit {
        offset: cand.offset,
        kind: cand.kind,
        examined,
        limit,
    }
}

fn prepare_analysis(
    cand: &Candidate,
    prefix: &[u8],
    analysis: &mut Analysis,
    opts: &ScanOptions,
) -> Result<u64, CarveOutcome> {
    if analysis.end == 0 || analysis.end > prefix.len() {
        return Err(CarveOutcome::Rejected("invalid carved length".into()));
    }
    let mut tail_trimmed_bytes = 0;
    if !analysis.complete {
        let Some(carved) = prefix.get(..analysis.end) else {
            return Err(CarveOutcome::Rejected("invalid carved length".into()));
        };
        let (trimmed, notes) = trim_incomplete_tail(carved);
        if trimmed < analysis.end {
            tail_trimmed_bytes = (analysis.end - trimmed) as u64;
            analysis.notes.extend(notes);
            analysis.end = trimmed;
        }
    }
    let end = analysis.end;
    if !analysis.complete && (end as u64) > opts.max_truncated_size {
        return Err(CarveOutcome::TooLargeTruncated {
            offset: cand.offset,
            kind: cand.kind,
            size: end as u64,
        });
    }
    if analysis.score < opts.min_score {
        // §9 Q13: with repair enabled, judge the candidate again after a
        // validated repair (the default; --no-repair-rescore keeps the legacy
        // gate). If the repair does not validate, finalize_analyzed_candidate
        // re-applies this same score.
        if !opts.repair || !opts.score_repaired || analysis.complete {
            return Err(CarveOutcome::LowScore {
                offset: cand.offset,
                kind: cand.kind,
                score: analysis.score,
            });
        }
    }
    if opts.complete_only && !analysis.complete {
        return Err(CarveOutcome::NotComplete);
    }
    Ok(tail_trimmed_bytes)
}

struct RepairState {
    attempted: bool,
    suffix: Vec<u8>,
    replacement: Option<Vec<u8>>,
    repaired: bool,
    post_repair_score: Option<u8>,
    sha256_output: Option<String>,
    sha256_original: Option<String>,
    recovered_rows: Option<u32>,
    total_rows: Option<u32>,
    detail: Option<ValidationDetail>,
    note: Option<String>,
    reason: Option<String>,
}

impl RepairState {
    fn new(attempted: bool) -> Self {
        Self {
            attempted,
            suffix: Vec::new(),
            replacement: None,
            repaired: false,
            post_repair_score: None,
            sha256_output: None,
            sha256_original: None,
            recovered_rows: None,
            total_rows: None,
            detail: None,
            note: None,
            reason: None,
        }
    }
}

/// Inputs to one repair attempt, grouped for H-22 without changing validation
/// order or budget accounting.
struct RepairAttempt<'a, 'b, 'g> {
    cand: &'a Candidate,
    analysis: &'a mut Analysis,
    prefix: &'a [u8],
    end: usize,
    opts: &'a ScanOptions,
    limits: ValidationLimits,
    budget: &'b MemoryBudget,
    /// H-53: the carve buffer permit. The repair stage exchanges it for the
    /// rebuilt-file permit instead of waiting while holding it.
    carve_guard: &'g mut BudgetGuard<'b>,
    stop: &'a Stop,
    work: &'a mut WorkCounter,
    work_limit: u64,
    attempted: bool,
}

/// One successfully validated rebuilt file, recorded on the analysis and the
/// repair state. Grouped to keep `attempt_repair` below the A-10 line limit.
struct RecordedRepair<'a> {
    analysis: &'a mut Analysis,
    state: &'a mut RepairState,
    prefix: &'a [u8],
    suffix: Vec<u8>,
    rebuilt: Vec<u8>,
    has_replacement: bool,
    rows: Option<(u32, u32)>,
    validated: ValidatedRepair,
}

fn record_validated_repair(ctx: RecordedRepair<'_>) {
    let RecordedRepair {
        analysis,
        state,
        prefix,
        suffix,
        rebuilt,
        has_replacement,
        rows,
        validated,
    } = ctx;
    let ValidatedRepair {
        analysis: rebuilt_analysis,
        detail,
        note,
    } = validated;
    state.post_repair_score = Some(rebuilt_analysis.score);
    state.sha256_output = Some(sha256_hex(&rebuilt));
    state.repaired = true;
    state.suffix = suffix;
    state.replacement = if has_replacement { Some(rebuilt) } else { None };
    state.recovered_rows = rows.map(|(kept, _)| kept);
    state.total_rows = rows.map(|(_, total)| total);
    state.detail = Some(detail);
    state.note = Some(note.clone());
    state.sha256_original = Some(sha256_hex(prefix));
    // Keep the original score and provenance notes; only the footer status
    // becomes complete after revalidation. §9 Q13: the rebuilt score is kept
    // separately so an opt-in rescore can use it later.
    analysis.complete = true;
    analysis.notes.extend(rebuilt_analysis.notes);
    analysis.notes.push(note);
}

/// H-21/H-04: build the repair plan and meter it. A rejected plan is recorded
/// on the state, not raised.
fn plan_repair(
    cand: &Candidate,
    prefix: &[u8],
    limits: ValidationLimits,
    work: &mut WorkCounter,
    work_limit: u64,
    state: &mut RepairState,
) -> Result<Option<RepairPlan>, CarveOutcome> {
    let meter = work.meter();
    let plan_result = build_plan(cand.kind, prefix, limits, Some(&meter));
    work.absorb(&meter);
    match plan_result {
        Ok(plan) => Ok(Some(plan)),
        Err(RepairError::WorkExhausted) => Err(work_limit_outcome(cand, work.used(), work_limit)),
        Err(RepairError::Rejected(reason)) => {
            state.reason = Some(reason);
            Ok(None)
        }
    }
}

fn attempt_repair(ctx: RepairAttempt<'_, '_, '_>) -> Result<RepairState, CarveOutcome> {
    let RepairAttempt {
        cand,
        analysis,
        prefix,
        end,
        opts,
        limits,
        budget,
        carve_guard,
        stop,
        work,
        work_limit,
        attempted,
    } = ctx;
    let Some(prefix) = prefix.get(..end) else {
        return Err(CarveOutcome::Rejected("invalid carved length".into()));
    };
    let mut state = RepairState::new(attempted);
    if !attempted {
        return Ok(state);
    }
    // H-21/H-04: build, revalidate, and only then expose the changed bytes.
    // A crop repair is a complete replacement; a PDF repair is still a suffix.
    let plan = plan_repair(cand, prefix, limits, work, work_limit, &mut state)?;
    if let Some(plan) = plan {
        let suffix = plan.suffix;
        let rows = plan.recovered_rows.zip(plan.total_rows);
        let has_replacement = plan.replacement.is_some();
        let replacement = plan.replacement;
        let rebuilt_len = if has_replacement {
            replacement.as_ref().map_or(0, Vec::len) as u64
        } else {
            (end as u64).saturating_add(suffix.len() as u64)
        };
        match usize::try_from(rebuilt_len) {
            Ok(rebuilt_len) => {
                // H-53: the carve buffer is no longer needed as working
                // memory once the rebuilt length is known. Exchange its permit
                // atomically and wait holding nothing; the prefix stays valid
                // in `scratch` for the rebuild.
                let want = rebuilt_len as u64;
                match budget.exchange(carve_guard.held(), want, "validating a repaired file", stop)
                {
                    Ok(()) => {
                        carve_guard.disarm();
                        let mut guard = BudgetGuard::assume(budget, want);
                        let mut rebuilt = Vec::new();
                        if rebuilt.try_reserve_exact(rebuilt_len).is_err() {
                            state.reason = Some("cannot reserve repair validation memory".into());
                        } else {
                            if has_replacement {
                                rebuilt = replacement.unwrap_or_default();
                            } else {
                                rebuilt.extend_from_slice(prefix);
                                rebuilt.extend_from_slice(&suffix);
                            }
                            if !work.add(rebuilt_len as u64) {
                                return Err(work_limit_outcome(
                                    cand,
                                    work.used().saturating_add(rebuilt_len as u64),
                                    work_limit,
                                ));
                            }
                            test_panic_probe(cand.offset, "validate");
                            let meter = work.meter();
                            let repair_result = validate_repair(
                                cand.kind,
                                &rebuilt,
                                limits,
                                opts.pdf_eof,
                                rows,
                                Some(&meter),
                            );
                            work.absorb(&meter);
                            match repair_result {
                                Ok(validated) => record_validated_repair(RecordedRepair {
                                    analysis,
                                    state: &mut state,
                                    prefix,
                                    suffix,
                                    rebuilt,
                                    has_replacement,
                                    rows,
                                    validated,
                                }),
                                Err(RepairError::WorkExhausted) => {
                                    return Err(work_limit_outcome(cand, work.used(), work_limit));
                                }
                                Err(RepairError::Rejected(reason)) => state.reason = Some(reason),
                            }
                        }
                        guard.release();
                    }
                    Err(BudgetWaitError::Interrupted) => {
                        carve_guard.disarm();
                        return Err(CarveOutcome::TimeLimit);
                    }
                    Err(error @ BudgetWaitError::TooLarge(_)) => {
                        // D-120 (amends D-104 clause 3): a rebuilt file that
                        // can never fit --max-memory declines the repair, not
                        // the file. Like every other repair failure the
                        // unrepaired carve continues with a reason note, so an
                        // opt-in --repair cannot lose a file the same scan
                        // carves without it. Nothing was exchanged: the carve
                        // guard stays armed and is released by its owner
                        // (disarming here leaked the permit, D-116).
                        state.reason = Some(error.to_string());
                    }
                    Err(error) => {
                        carve_guard.disarm();
                        state.reason = Some(error.to_string());
                    }
                }
            }
            Err(_) => state.reason = Some("repaired length is not addressable".into()),
        }
    }
    if !state.repaired {
        analysis
            .notes
            .push("repair attempted, not validated".into());
        if let Some(reason) = state.reason.as_ref() {
            analysis.notes.push(format!("repair reason: {reason}"));
        }
    }
    Ok(state)
}

/// Inputs of the validation-detail step, grouped for H-22 (D-124): everything
/// the step only reads. `repair` (whose detail is taken) and `work` (which is
/// metered) stay explicit arguments because the step mutates them.
struct DetailInputs<'a> {
    cand: &'a Candidate,
    analysis: &'a Analysis,
    prefix: &'a [u8],
    end: usize,
    opts: &'a ScanOptions,
    limits: ValidationLimits,
    work_limit: u64,
}

fn validation_detail_for(
    inputs: DetailInputs<'_>,
    repair: &mut RepairState,
    work: &mut WorkCounter,
) -> Result<ValidationDetail, CarveOutcome> {
    let DetailInputs {
        cand,
        analysis,
        prefix,
        end,
        opts,
        limits,
        work_limit,
    } = inputs;
    if let Some(detail) = repair.detail.take() {
        return Ok(detail);
    }
    let Some(prefix) = prefix.get(..end) else {
        return Err(CarveOutcome::Rejected("invalid carved length".into()));
    };
    if opts.validate == ValidationMode::Decode {
        if analysis.complete {
            let meter = work.meter();
            let detail =
                validate_deep_detail_meter(cand.kind, prefix, analysis, limits, Some(&meter));
            work.absorb(&meter);
            match detail {
                Ok(detail) => Ok(detail),
                Err(_) => Err(work_limit_outcome(cand, work.used(), work_limit)),
            }
        } else {
            Ok(ValidationDetail::new(
                Validation::Partial,
                vec!["file is truncated; decode validation skipped".into()],
            ))
        }
    } else if analysis.complete {
        // The PNG structural parser already recomputes every chunk CRC. A
        // failure is an integrity failure even in the default mode, while no
        // decoded byte count is claimed.
        let notes = analysis
            .integrity_checks
            .iter()
            .map(|check| check.note.clone())
            .collect();
        Ok(ValidationDetail {
            validation: if analysis.integrity_failed() {
                Validation::Partial
            } else {
                Validation::Structure
            },
            notes,
            checks: analysis.integrity_checks.clone(),
            validated_bytes: 0,
        })
    } else {
        Ok(ValidationDetail::new(
            Validation::Partial,
            vec!["file is truncated".into()],
        ))
    }
}

/// Inputs to the final carved-data assembly, grouped for H-22 without
/// changing validation labels, notes or output lengths.
struct CarveFinalize<'a> {
    cand: &'a Candidate,
    analysis: Analysis,
    detail: ValidationDetail,
    repair: RepairState,
    prefix: &'a [u8],
    end: usize,
    output_len: u64,
    tail_trimmed_bytes: u64,
    opts: &'a ScanOptions,
}

fn finalize_carved(ctx: CarveFinalize<'_>) -> Result<CarvedData, CarveOutcome> {
    let CarveFinalize {
        cand,
        mut analysis,
        detail,
        repair,
        prefix,
        end,
        output_len,
        tail_trimmed_bytes,
        opts,
    } = ctx;
    let Some(prefix) = prefix.get(..end) else {
        return Err(CarveOutcome::Rejected("invalid carved length".into()));
    };
    let ValidationDetail {
        validation,
        notes: mut validation_notes,
        checks: detail_checks,
        validated_bytes,
    } = detail;
    // `carved_size` describes bytes read; a crop repair emits fewer bytes than
    // the carved prefix, so it must not claim more checked bytes than it wrote.
    let checked_len = repair
        .replacement
        .as_ref()
        .map_or(end as u64, |v: &Vec<u8>| v.len() as u64);
    let validated_bytes = validated_bytes.min(checked_len);
    let status = analysis.status(repair.repaired);
    let validity = Validity::from_legacy(validation, status);
    let mut validation_checks =
        base_validity_checks(cand.kind, validation, status, &validation_notes);
    validation_checks.extend(detail_checks);
    if repair.attempted {
        let (ok, note) = if repair.repaired {
            (
                Some(true),
                repair
                    .note
                    .unwrap_or_else(|| "repair revalidated".to_string()),
            )
        } else {
            (
                Some(false),
                repair
                    .reason
                    .unwrap_or_else(|| "repair attempted, not validated".to_string()),
            )
        };
        validation_checks.push(ValidationCheck::new("repair", ok, note));
    }
    if analysis.complete && validation == Validation::Partial {
        if opts.validate == ValidationMode::Decode {
            analysis.score = analysis.score.saturating_sub(20);
        }
        analysis.notes.append(&mut validation_notes);
        if analysis.score < opts.min_score {
            return Err(CarveOutcome::LowScore {
                offset: cand.offset,
                kind: cand.kind,
                score: analysis.score,
            });
        }
    }
    let sha256 = match repair.sha256_output.clone() {
        Some(digest) => digest,
        None => sha256_hex_with_suffix(prefix, &repair.suffix),
    };
    let replacement_len = repair.replacement.as_ref().map(|v| v.len() as u64);
    let output_len = replacement_len.unwrap_or(output_len);
    Ok(CarvedData {
        candidate: cand.clone(),
        tail_trimmed_bytes,
        payload: PayloadSpec::Range {
            offset: cand.offset,
            len: end as u64,
        },
        output_len,
        analysis,
        sha256,
        sha256_original: repair.sha256_original,
        repaired: repair.repaired,
        repair_suffix: repair.suffix,
        repair_replacement: repair.replacement,
        recovered_rows: repair.recovered_rows,
        total_rows: repair.total_rows,
        validation,
        validity,
        validation_notes,
        validated_bytes,
        validation_checks,
        fragments: Vec::new(),
        checks: None,
        confidence: None,
        alternatives: None,
        join: None,
        join_alternatives: None,
    })
}

const CARVE_SCRATCH_RETAIN: usize = 1024 * 1024;

fn cap_carve_scratch(scratch: &mut Vec<u8>) {
    if scratch.capacity() > CARVE_SCRATCH_RETAIN {
        *scratch = Vec::new();
    } else {
        scratch.clear();
    }
}

/// H-48: the first window by kind. The benchmark and corpus histogram puts
/// 134 of 149 carved PNGs at or below 16 KiB (median 1.7 KiB); JPEG and PDF
/// keep the historical 64 KiB, which the measured 128/256 KiB JPEG windows
/// only step past with a delta read.
fn initial_carve_len(kind: FileType, hard_limit: u64) -> u64 {
    let preferred = match kind {
        FileType::Png => 16 * 1024,
        FileType::Jpeg
        | FileType::Pdf
        | FileType::Docx
        | FileType::Xlsx
        | FileType::Sqlite
        | FileType::Pptx
        | FileType::Mp4
        | FileType::Zip
        | FileType::Rar => 64 * 1024,
    };
    hard_limit.min(preferred)
}

/// H-53: immutable inputs for one carve-buffer growth step. Grouped to keep
/// the helper below the A-10 argument limit without an `allow`.
struct CarveGrowth<'a, 'b> {
    hard_limit: u64,
    budget: &'a MemoryBudget,
    cand: &'b Candidate,
    stop: &'b Stop,
}

fn grow_carve_buffer<'a>(
    scratch: &mut Vec<u8>,
    guard: &mut BudgetGuard<'a>,
    buf_len: &mut u64,
    read_from: &mut u64,
    growth: CarveGrowth<'a, '_>,
) -> Result<Option<CarveOutcome>> {
    let CarveGrowth {
        hard_limit,
        budget,
        cand,
        stop,
    } = growth;
    if *buf_len >= hard_limit {
        return Ok(Some(CarveOutcome::Rejected(
            "parser requested more data at the carve limit".into(),
        )));
    }
    let next = buf_len.saturating_mul(2).min(hard_limit);
    if next <= *buf_len {
        return Ok(Some(CarveOutcome::Rejected(
            "carve buffer cannot grow".into(),
        )));
    }
    if next > budget.limit() {
        return Ok(Some(CarveOutcome::SkippedBudget {
            offset: cand.offset,
            kind: cand.kind,
            needed: next,
        }));
    }
    // H-48: first try to reserve only the additional bytes and keep the
    // already-read prefix. This is a non-blocking probe; on contention fall
    // back to dropping the buffer and its permit before the blocking reserve,
    // so a waiter never holds a permit (ADR-H15/R2-02).
    let delta = next - *buf_len;
    if !scratch.is_empty() && budget.try_reserve(delta, "growing a carve buffer")? {
        guard.absorb(delta);
        scratch.resize(next as usize, 0);
        *buf_len = next;
        return Ok(None);
    }
    *scratch = Vec::new();
    guard.release();
    *read_from = 0;
    // A reserve failure here is an authoritative --max-memory error and is
    // propagated to the caller exactly as before the refactor. L4 (review)
    // observed that, after the `next > budget.limit()` pre-check above, the
    // remaining failure paths are unreachable unless the u64 accounting
    // addition overflows (which requires an absurd --max-memory). Do not map
    // that error to a skip: it is still a real, reportable budget failure.
    // H-53: the wait honours `Stop`; the old buffer and its permit are already
    // gone, so the waiter holds nothing while it sleeps.
    *guard = match BudgetGuard::reserve_interruptible(budget, next, "growing a carve buffer", stop)
    {
        Ok(guard) => guard,
        Err(BudgetWaitError::Interrupted) => return Ok(Some(CarveOutcome::TimeLimit)),
        Err(error) => return Err(error.into()),
    };
    scratch.resize(next as usize, 0);
    *buf_len = next;
    Ok(None)
}

/// Inputs to the repair/validate/finalize stage after a candidate has been
/// fully analyzed. Kept separate so `carve_one_with_scratch` stays within the
/// A-10 line limit without changing the order of work accounting or probes.
struct AnalyzedCandidateCtx<'a, 'b> {
    cand: &'a Candidate,
    analysis: Analysis,
    prefix: &'a [u8],
    tail_trimmed_bytes: u64,
    opts: &'a ScanOptions,
    limits: ValidationLimits,
    budget: &'b MemoryBudget,
    stop: &'a Stop,
    work: &'a mut WorkCounter,
    work_limit: u64,
}

fn finalize_analyzed_candidate<'a, 'b>(
    ctx: AnalyzedCandidateCtx<'a, 'b>,
    carve_guard: &mut BudgetGuard<'b>,
) -> Result<CarveOutcome> {
    let AnalyzedCandidateCtx {
        cand,
        mut analysis,
        prefix,
        tail_trimmed_bytes,
        opts,
        limits,
        budget,
        stop,
        work,
        work_limit,
    } = ctx;
    let end = analysis.end;
    // Validator scratch is bounded by its own flag and, for this scan, can
    // never raise the shared working-memory ceiling.
    let repair_attempted = opts.repair && !analysis.complete;
    let mut repair = match attempt_repair(RepairAttempt {
        cand,
        analysis: &mut analysis,
        prefix,
        end,
        opts,
        limits,
        budget,
        carve_guard,
        stop,
        work: &mut *work,
        work_limit,
        attempted: repair_attempted,
    }) {
        Ok(state) => state,
        Err(outcome) => return Ok(outcome),
    };

    // §9 Q13: the default path defers the first score gate; apply it here to
    // the validated repair, or to the original score when no repair passed.
    if opts.repair && opts.score_repaired {
        let score = if repair.repaired {
            repair.post_repair_score.unwrap_or(analysis.score)
        } else {
            analysis.score
        };
        if score < opts.min_score {
            return Ok(CarveOutcome::LowScore {
                offset: cand.offset,
                kind: cand.kind,
                score,
            });
        }
    }

    let output_len = repair.replacement.as_ref().map_or_else(
        || (end as u64).saturating_add(repair.suffix.len() as u64),
        |bytes| bytes.len() as u64,
    );
    if output_len < opts.min_size {
        return Ok(CarveOutcome::TooSmall(output_len));
    }

    let validate_bytes = if repair.detail.is_none()
        && opts.validate == ValidationMode::Decode
        && analysis.complete
    {
        end as u64
    } else {
        0
    };
    test_panic_probe(cand.offset, "validate");
    if validate_bytes > 0 && !work.add(validate_bytes) {
        return Ok(work_limit_outcome(
            cand,
            work.used().saturating_add(validate_bytes),
            work_limit,
        ));
    }
    let detail = match validation_detail_for(
        DetailInputs {
            cand,
            analysis: &analysis,
            prefix,
            end,
            opts,
            limits,
            work_limit,
        },
        &mut repair,
        work,
    ) {
        Ok(detail) => detail,
        Err(outcome) => return Ok(outcome),
    };
    match finalize_carved(CarveFinalize {
        cand,
        analysis,
        detail,
        repair,
        prefix,
        end,
        output_len,
        tail_trimmed_bytes,
        opts,
    }) {
        Ok(data) => Ok(CarveOutcome::Carved(Box::new(data))),
        Err(outcome) => Ok(outcome),
    }
}

fn carve_one(
    source: &dyn ImageSource,
    cand: &Candidate,
    opts: &ScanOptions,
    budget: &MemoryBudget,
    stop: &Stop,
    scratch: &mut Vec<u8>,
) -> Result<CarveOutcome> {
    let result = carve_one_with_scratch(source, cand, opts, budget, stop, scratch);
    cap_carve_scratch(scratch);
    result
}

/// H-53: reserve the first carve window or return the caller's outcome. Kept
/// separate so `carve_one_with_scratch` stays below the A-10 line limit.
fn reserve_carve_buffer<'a>(
    budget: &'a MemoryBudget,
    bytes: u64,
    cand: &Candidate,
    stop: &Stop,
) -> std::result::Result<BudgetGuard<'a>, CarveOutcome> {
    match BudgetGuard::reserve_interruptible(budget, bytes, "allocating a carve buffer", stop) {
        Ok(guard) => Ok(guard),
        Err(BudgetWaitError::Interrupted) => Err(CarveOutcome::TimeLimit),
        Err(BudgetWaitError::TooLarge(_)) => Err(CarveOutcome::SkippedBudget {
            offset: cand.offset,
            kind: cand.kind,
            needed: bytes,
        }),
        Err(error) => Err(CarveOutcome::Rejected(error.to_string())),
    }
}

fn carve_one_with_scratch(
    source: &dyn ImageSource,
    cand: &Candidate,
    opts: &ScanOptions,
    budget: &MemoryBudget,
    stop: &Stop,
    scratch: &mut Vec<u8>,
) -> Result<CarveOutcome> {
    if stop.check() {
        return Ok(CarveOutcome::TimeLimit);
    }
    let available = cand.extent_end.saturating_sub(cand.offset);
    let hard_limit = available.min(opts.max_size);
    if hard_limit < 16 {
        return Ok(CarveOutcome::Rejected(
            "file candidate too close to extent end".into(),
        ));
    }
    let initial_len = initial_carve_len(cand.kind, hard_limit);
    let mut guard = match reserve_carve_buffer(budget, initial_len, cand, stop) {
        Ok(guard) => guard,
        Err(outcome) => return Ok(outcome),
    };
    scratch.clear();
    scratch.resize(initial_len as usize, 0);
    let mut buf_len = initial_len;
    let mut read_from = 0u64;
    let work_limit = effective_max_work(opts);
    let mut work = WorkCounter::new(work_limit);
    // H-25: structural truncation detection may inflate a bounded IDAT/Flate
    // prefix, so it shares the same decode budget as deep validation.
    let limits = ValidationLimits::new(opts.max_validator_memory.min(budget.limit()));

    loop {
        if stop.check() {
            return Ok(CarveOutcome::TimeLimit);
        }
        // H-48: a growth that kept its permit reads only the new suffix;
        // the fallback path resets `read_from` after dropping the prefix.
        let read_len = buf_len as usize;
        if read_from < buf_len {
            let start = read_from as usize;
            let Some(dst) = scratch.get_mut(start..read_len) else {
                return Ok(CarveOutcome::Rejected("invalid carve buffer length".into()));
            };
            if let Err(e) = read_exact_at(source, dst, cand.offset + start as u64) {
                return Ok(CarveOutcome::Rejected(format!("read error: {e}")));
            }
            read_from = buf_len;
        }
        let at_limit = buf_len >= hard_limit;
        if !work.add(read_len as u64) {
            return Ok(work_limit_outcome(
                cand,
                work.used().saturating_add(read_len as u64),
                work_limit,
            ));
        }
        test_panic_probe(cand.offset, "analyze");
        let meter = work.meter();
        let need = match scratch.get(..read_len) {
            Some(read_prefix) => analyze_with_limits_meter(
                cand.kind,
                read_prefix,
                at_limit,
                opts.pdf_eof,
                limits,
                Some(&meter),
            ),
            None => {
                return Ok(CarveOutcome::Rejected("invalid carve buffer length".into()));
            }
        };
        work.absorb(&meter);
        match need {
            Need::Analyzed(mut analysis) => {
                let Some(read_prefix) = scratch.get(..read_len) else {
                    return Ok(CarveOutcome::Rejected("invalid carve buffer length".into()));
                };
                let tail_trimmed_bytes =
                    match prepare_analysis(cand, read_prefix, &mut analysis, opts) {
                        Ok(trimmed) => trimmed,
                        Err(outcome) => return Ok(outcome),
                    };
                return finalize_analyzed_candidate(
                    AnalyzedCandidateCtx {
                        cand,
                        analysis,
                        prefix: read_prefix,
                        tail_trimmed_bytes,
                        opts,
                        limits,
                        budget,
                        stop,
                        work: &mut work,
                        work_limit,
                    },
                    &mut guard,
                );
            }
            Need::More => {
                if let Some(outcome) = grow_carve_buffer(
                    scratch,
                    &mut guard,
                    &mut buf_len,
                    &mut read_from,
                    CarveGrowth {
                        hard_limit,
                        budget,
                        cand,
                        stop,
                    },
                )? {
                    return Ok(outcome);
                }
            }
            Need::Reject(reason) => return Ok(CarveOutcome::Rejected(reason)),
            Need::WorkLimit => {
                return Ok(work_limit_outcome(cand, work.used(), work_limit));
            }
        }
    }
}

fn trim_zero_tail(data: &[u8]) -> usize {
    let mut end = data.len();
    while end > 0 && data.get(end - 1) == Some(&0) {
        end -= 1;
    }
    // Keep a short floor so an all-zero candidate does not become empty.
    end.max(16.min(data.len()))
}

/// H-25: trim one repeated byte from the end of an incomplete candidate.
/// Zero trimming keeps its historical behaviour. A long `0xFF` run (a fill
/// pattern, never entropy-coded data because a literal FF is stuffed as FF 00)
/// is trimmed only at the very end, never before a marker or inside entropy
/// data. The zero trim runs first so trailing zero padding cannot hide an
/// adjacent FF run; a short stuffed FF 00 is left alone.
const MIN_FF_TAIL_RUN: usize = 512;

fn trailing_ff_run(data: &[u8], end: usize) -> usize {
    let mut start = end;
    while start > 0 && data.get(start - 1) == Some(&0xFF) {
        start -= 1;
    }
    end - start
}

fn trim_incomplete_tail(data: &[u8]) -> (usize, Vec<String>) {
    let mut notes = Vec::new();
    let zero_end = trim_zero_tail(data);
    if zero_end < data.len() {
        notes.push(format!(
            "trimmed {} trailing zero byte(s)",
            data.len() - zero_end
        ));
    }
    let mut end = zero_end;
    let run = trailing_ff_run(data, end);
    if run >= MIN_FF_TAIL_RUN {
        let floor = 16.min(data.len());
        let trimmed_end = end.saturating_sub(run).max(floor);
        if trimmed_end < end {
            notes.push(format!(
                "trimmed {} trailing 0xFF byte(s)",
                end - trimmed_end
            ));
            end = trimmed_end;
        }
    }
    (end, notes)
}

// ---------------------------------------------------------------------------
// B-06: bounded bifragment gap carving
//
// A stitch is attempted only between two volume-cluster-aligned fragments.
// The head comes from a normal header candidate; the tail starts at a later
// cluster boundary and ends at a format footer.  Every structurally complete
// join must pass the deep validator before it is accepted, so a stitched file
// can never be reported as verified on structural evidence alone.

#[derive(Debug, Clone, Copy)]
struct FragmentJoin {
    /// Exclusive end of the head fragment (a cluster boundary).
    cut: u64,
    /// Start of the tail fragment (a cluster boundary).
    tail_start: u64,
    /// Exclusive end of the footer bytes.
    footer_end: u64,
    /// Number of clusters skipped between the two fragments.
    gap_clusters: u64,
    /// How many skipped clusters look like filler or another file's header.
    gap_matches: u64,
    /// H-30: this gap was found by the PNG chunk-CRC/chunk-header oracle and
    /// must be tried before the weaker filler/header-only candidates.
    png_oracle: bool,
}

impl FragmentJoin {
    /// Clusters between the fragments with no simple filler/header signal.
    /// Lower is better: a real split leaves filler, not ordinary file bytes.
    fn unexplained_gap(&self) -> u64 {
        self.gap_clusters.saturating_sub(self.gap_matches)
    }
}

struct JoinAttempt {
    data: Option<CarvedData>,
    deep_checked: bool,
    skipped_budget: Option<(u64, u64)>,
    work_limit: Option<WorkLimit>,
}

fn footer_needle(kind: FileType) -> &'static [u8] {
    match kind {
        FileType::Jpeg => &[0xFF, 0xD9],
        FileType::Png => &[
            0x00, 0x00, 0x00, 0x00, b'I', b'E', b'N', b'D', 0xAE, 0x42, 0x60, 0x82,
        ],
        FileType::Pdf => b"%%EOF",
        // Never searched: `supports_fragment_join` is false (D-137).
        FileType::Docx | FileType::Xlsx | FileType::Pptx | FileType::Zip => b"PK\x05\x06",
        FileType::Sqlite => b"SQLite format 3\0",
        // Never searched either (D-142): no fragment join for MP4 or RAR.
        FileType::Mp4 => b"moov",
        FileType::Rar => b"Rar!\x1a\x07",
    }
}

fn find_footers(
    source: &dyn ImageSource,
    extents: &[Extent],
    kinds: &[FileType],
    opts: &ScanOptions,
    budget: &MemoryBudget,
    scan_end: u64,
) -> Result<HashMap<FileType, Vec<u64>>> {
    let mut found: HashMap<FileType, Vec<u64>> = kinds.iter().map(|&k| (k, Vec::new())).collect();
    let cap = opts.max_frag_candidates.saturating_mul(4).min(8192);
    // H-39: the bounded hit lists are working memory, so charge them to the
    // shared permit pool. The estimate includes the per-entry map overhead.
    let _footer_guard = BudgetGuard::reserve(
        budget,
        cap.saturating_mul(kinds.len()).saturating_mul(32) as u64,
        "bounded fragment footer lists",
    )?;
    // H-12b: fragment footer scanning also avoids a per-chunk task vector.
    'chunks: for task in TaskPlan::new(extents, 1024 * 1024).iter() {
        // H-39: a footer can only follow a head inside that head's
        // max-size/max-gap window; scanning past every such window cannot
        // produce a usable footer. This keeps sparse multi-GiB volumes flat.
        if task.start >= scan_end {
            break 'chunks;
        }
        let allowed = (scan_end - task.start).min(task.scan_len);
        let mut buf = vec![0u8; task.read_len as usize];
        read_exact_at(source, &mut buf, task.start)
            .with_context(|| format!("cannot read fragment scan chunk at {}", task.start))?;
        let searchable = buf.get(..allowed as usize).unwrap_or(&buf);
        for &kind in kinds {
            if !kind.supports_fragment_join() {
                continue;
            }
            let needle = footer_needle(kind);
            let Some(hits) = found.get_mut(&kind) else {
                continue;
            };
            if hits.len() >= cap {
                continue;
            }
            for rel in memchr::memmem::find_iter(searchable, needle) {
                if hits.len() >= cap {
                    break;
                }
                let mut footer_len = needle.len();
                // PDF %%EOF is followed by an optional line ending that is
                // part of the original file.  Include it so a stitch can be
                // byte-identical rather than one byte short.
                if kind == FileType::Pdf {
                    let after = rel + footer_len;
                    if buf.get(after) == Some(&b'\r') && buf.get(after + 1) == Some(&b'\n') {
                        footer_len += 2;
                    } else if buf.get(after).is_some_and(|b| *b == b'\n' || *b == b'\r') {
                        footer_len += 1;
                    }
                }
                let end = task.start + rel as u64 + footer_len as u64;
                if end <= scan_end && end <= task.start + task.scan_len && hits.last() != Some(&end)
                {
                    hits.push(end);
                }
            }
        }
        if kinds
            .iter()
            .all(|kind| found.get(kind).is_some_and(|hits| hits.len() >= cap))
        {
            break 'chunks;
        }
    }
    for hits in found.values_mut() {
        hits.sort_unstable();
        hits.dedup();
        hits.truncate(cap);
    }
    Ok(found)
}

/// A complete contiguous carve that contains more than one footer for its own
/// type is likely an interleaved splice, not one intact file. This is the
/// second cheap B-06 signal: the first is filler inside a contiguous carve.
fn contiguous_range_has_multiple_footers(
    source: &dyn ImageSource,
    kind: FileType,
    start: u64,
    len: u64,
    stop: &Stop,
) -> bool {
    let needle = footer_needle(kind);
    let overlap = needle.len().saturating_sub(1);
    let mut buf = vec![0u8; 1024 * 1024];
    let mut carry = Vec::new();
    let mut offset = start;
    let end = start.saturating_add(len.min(16 * 1024 * 1024));
    let mut count = 0usize;
    while offset < end {
        if stop.check() {
            return false;
        }
        let want = buf.len().saturating_sub(carry.len()) as u64;
        let take = (end - offset).min(want) as usize;
        let filled = carry.len() + take;
        let Some(window) = buf.get_mut(..filled) else {
            return false;
        };
        let (head, tail) = window.split_at_mut(carry.len());
        head.copy_from_slice(&carry);
        if read_exact_at(source, tail, offset).is_err() {
            return false;
        }
        count += memchr::memmem::find_iter(&*window, needle).count();
        if count > 1 {
            return true;
        }
        carry.clear();
        if filled > overlap {
            if let Some(tail) = window.get(filled - overlap..) {
                carry.extend_from_slice(tail);
            }
        }
        offset += take as u64;
    }
    false
}

/// D-127: how far past the end of a PDF carve B-06 looks for another footer.
/// `smart` ends a carve at the first footer that no revision follows, so it no
/// longer reaches a later footer across unrelated bytes by itself; that is how
/// an interleaved splice used to show two footers. The reach is the initial
/// PDF carve window, the distance `smart` could see.
const TRAILING_FOOTER_REACH: u64 = 64 * 1024;

/// D-127: true when another `%%EOF` follows the carve before the next `%PDF-`
/// header, within [`TRAILING_FOOTER_REACH`] and the candidate's extent. The
/// carve then ends at a footer that another fragment may continue, the same
/// signal as a second footer inside the carve.
fn footer_follows_carve(
    source: &dyn ImageSource,
    cand: &Candidate,
    carve_end: u64,
    stop: &Stop,
) -> bool {
    let end = carve_end
        .saturating_add(TRAILING_FOOTER_REACH)
        .min(cand.extent_end)
        .min(source.len());
    let Some(len) = end.checked_sub(carve_end).filter(|len| *len > 0) else {
        return false;
    };
    let Ok(len) = usize::try_from(len) else {
        return false;
    };
    if stop.check() {
        return false;
    }
    let mut buf = vec![0u8; len];
    if read_exact_at(source, &mut buf, carve_end).is_err() {
        return false;
    }
    // The next document header ends the reach: what follows belongs to it.
    let reach = match memchr::memmem::find(&buf, b"%PDF-") {
        Some(header) => buf.get(..header).unwrap_or(&buf),
        None => &buf,
    };
    memchr::memmem::find(reach, b"%%EOF").is_some()
}

fn cluster_base(fs: &FsInfo) -> u64 {
    fs.data_start.max(fs.offset)
}

fn is_cluster_boundary(offset: u64, fs: &FsInfo) -> bool {
    fs.cluster_size != 0
        && offset
            .checked_sub(cluster_base(fs))
            .is_some_and(|rel| rel % fs.cluster_size == 0)
}

fn next_cluster_boundary(offset: u64, fs: &FsInfo) -> Option<u64> {
    if fs.cluster_size == 0 {
        return None;
    }
    let base = cluster_base(fs);
    let floor = offset.checked_sub(offset.checked_sub(base)? % fs.cluster_size)?;
    if floor == offset {
        offset.checked_add(fs.cluster_size)
    } else {
        floor.checked_add(fs.cluster_size)
    }
}

fn range_covered(extents: &[Extent], start: u64, end: u64) -> bool {
    extents
        .iter()
        .any(|e| start >= e.offset && end <= e.end() && start < end)
}

fn starts_with_file_header(window: &[u8]) -> bool {
    const HEADERS: [&[u8]; 3] = [
        &[0xFF, 0xD8, 0xFF],
        &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A],
        b"%PDF-",
    ];
    HEADERS.iter().any(|header| window.starts_with(header))
}

/// Cheap prefilter for a prospective tail fragment. A B-06 tail is the
/// remainder of a file, not another header and not an empty gap. Rejecting
/// those here keeps the expensive deep-validation work-unit budget focused on
/// joins that can plausibly be real fragments (H-29).
fn tail_window_plausible(source: &dyn ImageSource, tail_start: u64) -> bool {
    let mut window = [0u8; 32];
    if read_exact_at(source, &mut window, tail_start).is_err() {
        return false;
    }
    !window.iter().all(|&byte| byte == 0) && !starts_with_file_header(&window)
}

/// Cheaply recognise the cluster immediately before a tail start as filler
/// left by a split (all zero, a small repeated alphabet, or a short repeated
/// pattern). Real compressed file bytes are not low-entropy in this way, so
/// this rejects the many tail windows that merely sit inside one fragment.
fn window_is_gap_like(window: &[u8]) -> bool {
    if window.len() < 8 {
        return false;
    }
    if window.iter().all(|&byte| byte == 0) {
        return true;
    }
    let mut seen = [false; 256];
    let unique = window
        .iter()
        .filter(|&&byte| {
            let Some(slot) = seen.get_mut(usize::from(byte)) else {
                return false;
            };
            let was_seen = *slot;
            *slot = true;
            !was_seen
        })
        .count();
    if unique <= 8 {
        return true;
    }
    (1..=32).any(|period| {
        window.iter().enumerate().all(|(index, &byte)| {
            window
                .get(index % period)
                .is_some_and(|&sample| sample == byte)
        })
    })
}

/// Detect a filler run inside an otherwise complete contiguous carve. This is
/// the cheap signal that a structurally complete file may actually be two
/// fragments separated by a gap; such a candidate must be deep-validated even
/// when `--validate` is the default structural mode (H-29).
fn contiguous_range_has_gap(
    source: &dyn ImageSource,
    cluster_size: u64,
    start: u64,
    len: u64,
    stop: &Stop,
) -> bool {
    if cluster_size == 0 || len <= cluster_size.saturating_mul(2) {
        return false;
    }
    // H-39: bound the P5 re-read cost with a stop check and a small scan cap.
    let scan_limit = cluster_size.saturating_mul(4096).min(len);
    let sample_len = cluster_size.min(64) as usize;
    let clusters_per_block = (256 * 1024u64 / cluster_size).max(1);
    let span = cluster_size.saturating_mul(clusters_per_block);
    let mut buf = vec![0u8; span.saturating_add(sample_len as u64) as usize];
    let step = usize::try_from(cluster_size).unwrap_or(usize::MAX);
    let mut offset = start.saturating_add(cluster_size);
    let end = start
        .saturating_add(scan_limit)
        .saturating_sub(cluster_size);
    while offset < end {
        if stop.check() {
            return false;
        }
        let block_end = end.min(offset.saturating_add(span));
        let take = (block_end - offset) as usize;
        let read_len = take + sample_len;
        let Some(read_buf) = buf.get_mut(..read_len) else {
            return false;
        };
        if read_exact_at(source, read_buf, offset).is_err() {
            return false;
        }
        let mut rel = 0usize;
        while rel < take {
            let Some(sample) = read_buf.get(rel..rel.saturating_add(sample_len)) else {
                return false;
            };
            if window_is_gap_like(sample) {
                return true;
            }
            rel = rel.saturating_add(step);
        }
        offset = block_end;
    }
    false
}

/// Precompute which clusters begin with filler (zeros, a repeated byte/pattern)
/// or another file's header. Footer-only joins can reassemble a contiguous
/// carve with a few bytes cut out of its tail; those gaps contain ordinary file
/// bytes and score worse than a real split. One pass per head keeps the cheap
/// signal cheap even when many tail/cut combinations are enumerated.
///
/// D-143 (LZ-04): `count` clusters from `start` are reserved fallibly; the
/// caller has already charged them to the scan budget. `None` means the
/// allocator refused. After an early stop the vectors are shrunk so the
/// charge can follow their real size.
fn gap_cluster_flags(
    source: &dyn ImageSource,
    start: u64,
    cluster_size: u64,
    count: u64,
    stop: &Stop,
    deadline: Instant,
) -> Option<GapFlags> {
    let sample_len = cluster_size.min(64) as usize;
    let mut window = vec![0u8; sample_len];
    let capacity = usize::try_from(count).ok()?;
    let mut filler: Vec<bool> = Vec::new();
    let mut header: Vec<bool> = Vec::new();
    let mut tail_plausible: Vec<bool> = Vec::new();
    filler.try_reserve_exact(capacity).ok()?;
    header.try_reserve_exact(capacity).ok()?;
    tail_plausible.try_reserve_exact(capacity).ok()?;
    for index in 0..count {
        if index % 4096 == 0 && (stop.check() || Instant::now() >= deadline) {
            break;
        }
        let Some(offset) = start.checked_add(index.saturating_mul(cluster_size)) else {
            filler.push(false);
            header.push(false);
            tail_plausible.push(false);
            continue;
        };
        let readable = read_exact_at(source, &mut window, offset).is_ok();
        let is_header = readable && starts_with_file_header(&window);
        // H-39: `tail_window_plausible` samples exactly 32 bytes, so derive
        // the cached decision from the same prefix. If the 64-byte filler
        // sample crossed the extent end but 32 bytes are still readable, make
        // the one fallback read needed to keep the two paths identical.
        let mut probe = [0u8; 32];
        let (probe_ok, probe_bytes): (bool, &[u8]) = if readable {
            (
                true,
                window
                    .get(..window.len().min(probe.len()))
                    .map_or(&[], |slice| slice),
            )
        } else if read_exact_at(source, &mut probe, offset).is_ok() {
            (true, probe.as_slice())
        } else {
            (false, &[])
        };
        let probe_is_header = probe_ok && starts_with_file_header(probe_bytes);
        let probe_all_zero = probe_ok && probe_bytes.iter().all(|&byte| byte == 0);
        filler.push(readable && window_is_gap_like(&window));
        header.push(is_header);
        // H-39: same semantics as tail_window_plausible() but from the
        // already-read window, so the tail probe is O(1) per lookup.
        tail_plausible.push(probe_ok && !probe_all_zero && !probe_is_header);
    }
    if filler.len() < capacity {
        filler.shrink_to_fit();
        header.shrink_to_fit();
        tail_plausible.shrink_to_fit();
    }
    Some(GapFlags {
        start,
        cluster_size,
        filler,
        header,
        tail_plausible,
    })
}

fn gap_cluster_matches(flags: &GapFlags, cut: u64, tail_start: u64) -> u64 {
    if tail_start <= cut || flags.cluster_size == 0 {
        return 0;
    }
    // Clusters before the flags' first cluster are unknown and do not match.
    let first = cut.max(flags.start).saturating_sub(flags.start) / flags.cluster_size;
    let last = tail_start.saturating_sub(flags.start) / flags.cluster_size;
    (first..last)
        .filter(|&index| {
            let index = usize::try_from(index).unwrap_or(usize::MAX);
            flags.filler.get(index).copied().unwrap_or(false)
                || flags.header.get(index).copied().unwrap_or(false)
        })
        .count() as u64
}

fn join_rank(join: &FragmentJoin) -> (u8, u64, std::cmp::Reverse<u64>, u64, u64, u64, u64) {
    (
        // H-30: the PNG CRC/chunk-header oracle explains a gap directly, so it
        // is tried before filler-only candidates even though the gap bytes may
        // be high entropy. Existing joins keep their relative ordering.
        u8::from(!join.png_oracle),
        join.unexplained_gap(),
        // Among fully explained gaps, more filler evidence is stronger than a
        // merely smaller gap; a three-cluster zero run is a better split than
        // one zero cluster cut out of a contiguous file.
        std::cmp::Reverse(join.gap_matches),
        join.gap_clusters,
        join.tail_start,
        join.footer_end,
        join.cut,
    )
}

type JoinRank = (u8, u64, std::cmp::Reverse<u64>, u64, u64, u64, u64);

/// H-39: heap entry ordered by [`join_rank`] only. Two joins with the same rank
/// are the same geometry, so dropping one is not observable. The heap keeps the
/// best `max_frag_candidates` filler joins while they are enumerated and its
/// root supplies the worst retained rank, which lets the monotone gap scan stop
/// early without changing the sort-then-truncate result.
#[derive(Clone, Copy)]
struct RankedJoin {
    rank: JoinRank,
    join: FragmentJoin,
}

impl PartialEq for RankedJoin {
    fn eq(&self, other: &Self) -> bool {
        self.rank == other.rank
    }
}

impl Eq for RankedJoin {}

impl PartialOrd for RankedJoin {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for RankedJoin {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.rank.cmp(&other.rank)
    }
}

/// H-30: derive PNG bifragment candidates from the chunk CRC-32 oracle.
///
/// The oracle is only a candidate generator. Every join returned here still
/// goes through the unchanged structural analysis and deep decode validator in
/// [`try_fragment_join`]. All reads are checked against scanned extents, so an
/// allocated island cannot be sampled unless `--mode raw` selected it.
const PNG_ORACLE_HEAD_CAP: u64 = 8 * 1024 * 1024;
const PNG_ORACLE_CHUNK_CAP: usize = 1024 * 1024;
const PNG_ORACLE_CUT_CAP: usize = 64;
const PNG_ORACLE_FOOTERS: usize = 8;

struct CandidateJoinsCtx<'a> {
    source: &'a dyn ImageSource,
    cand: &'a Candidate,
    fs: &'a FsInfo,
    extents: &'a [Extent],
    opts: &'a ScanOptions,
    budget: &'a MemoryBudget,
    stop: &'a Stop,
    /// H-39: B-06's fragment-stage wall-clock safety net. Work units remain
    /// authoritative; this only bounds a single head's expensive enumeration.
    frag_deadline: Instant,
    /// H-39: one gap-flag pass per volume extent, shared by every head in it.
    gap_flags: &'a RefCell<GapFlagCache>,
}

type GapFlagKey = (u64, u64, u64);

/// H-39/D-143: filler, header and tail-plausibility flags of consecutive
/// clusters, index 0 being the cluster at `start`. An offset outside the
/// flags is unknown: no filler, no header, and the tail probe falls back to a
/// direct read.
struct GapFlags {
    start: u64,
    cluster_size: u64,
    filler: Vec<bool>,
    header: Vec<bool>,
    tail_plausible: Vec<bool>,
}

impl GapFlags {
    fn empty(start: u64, cluster_size: u64) -> Self {
        Self {
            start,
            cluster_size,
            filler: Vec::new(),
            header: Vec::new(),
            tail_plausible: Vec::new(),
        }
    }

    fn index(&self, offset: u64) -> Option<usize> {
        if self.cluster_size == 0 {
            return None;
        }
        let delta = offset.checked_sub(self.start)?;
        usize::try_from(delta / self.cluster_size).ok()
    }

    fn filler(&self, offset: u64) -> bool {
        self.index(offset)
            .and_then(|index| self.filler.get(index))
            .copied()
            .unwrap_or(false)
    }

    fn tail_plausible(&self, offset: u64) -> Option<bool> {
        self.index(offset)
            .and_then(|index| self.tail_plausible.get(index))
            .copied()
    }

    /// Bytes held, counted from capacity (one byte per `bool`).
    fn bytes(&self) -> u64 {
        (self.filler.capacity() + self.header.capacity() + self.tail_plausible.capacity()) as u64
    }
}

/// One head's request for gap flags: the extent key, the head offset and the
/// span its joins can reach.
#[derive(Clone, Copy)]
struct GapFlagRequest {
    key: GapFlagKey,
    head: u64,
    span: u64,
    deadline: Instant,
}

/// Bytes charged for `count` clusters: three one-byte flags each.
fn gap_flag_bytes(count: u64) -> u64 {
    count.saturating_mul(3)
}

/// D-144 (LZ-16): head windows kept at once. Heads close together share a
/// window, so a few cover a run of candidates without holding much memory.
const GAP_FLAG_WINDOWS: usize = 4;

/// A cached head window: the extent key, its first cluster offset and its
/// cluster count.
type GapFlagWindowKey = (GapFlagKey, u64, u64);

#[derive(Default)]
struct GapFlagCache {
    entries: HashMap<GapFlagKey, Arc<GapFlags>>,
    /// D-144 (LZ-16): recently used head windows, oldest first. Their bytes
    /// are part of `bytes` and released when a window is evicted.
    windows: VecDeque<(GapFlagWindowKey, Arc<GapFlags>, u64)>,
    bytes: u64,
}

impl GapFlagCache {
    /// Return the flags for one volume extent, computing and caching them on
    /// first use; a hit shares the cached flags without copying them. The
    /// cache is released to the shared budget when the fragment pass ends.
    ///
    /// D-143 (LZ-04): the flags are charged to the budget before they are
    /// allocated. When the whole extent does not fit, a window around the
    /// head is used instead. D-144 (LZ-16): that window starts at a
    /// span-sized block boundary and covers two blocks, so every head in the
    /// same block reuses it; the last few windows stay cached. When the
    /// window does not fit either, only the clusters this head can join
    /// (`head` to `head + span`) are computed, held by the returned guard and
    /// not cached. When even those do not fit, the flags are empty: gaps
    /// count as unexplained and tails are probed directly.
    fn flags<'b>(
        &mut self,
        ctx: &CandidateJoinsCtx<'b>,
        base: u64,
        span: u64,
    ) -> (Arc<GapFlags>, Option<BudgetGuard<'b>>) {
        let request = GapFlagRequest {
            key: (base, ctx.fs.cluster_size, ctx.cand.extent_end),
            head: ctx.cand.offset,
            span,
            deadline: ctx.frag_deadline,
        };
        self.fetch(ctx.source, ctx.budget, ctx.stop, &request)
    }

    fn fetch<'b>(
        &mut self,
        source: &dyn ImageSource,
        budget: &'b MemoryBudget,
        stop: &Stop,
        request: &GapFlagRequest,
    ) -> (Arc<GapFlags>, Option<BudgetGuard<'b>>) {
        let GapFlagRequest {
            key,
            head,
            span,
            deadline,
        } = *request;
        if let Some(flags) = self.entries.get(&key) {
            return (Arc::clone(flags), None);
        }
        let (base, cluster_size, extent_end) = key;
        if cluster_size == 0 {
            return (Arc::new(GapFlags::empty(base, cluster_size)), None);
        }
        let count = (extent_end.saturating_sub(base) / cluster_size).saturating_add(1);
        let want = gap_flag_bytes(count);
        // H-53: a non-blocking probe cannot make the fragment stage wait
        // while it holds other buffers.
        if budget
            .try_reserve(want, "caching B-06 gap flags")
            .unwrap_or(false)
        {
            if let Some(flags) =
                gap_cluster_flags(source, base, cluster_size, count, stop, deadline)
            {
                let held = flags.bytes().min(want);
                budget.release(want - held);
                self.bytes = self.bytes.saturating_add(held);
                let flags = Arc::new(flags);
                self.entries.insert(key, Arc::clone(&flags));
                return (flags, None);
            }
            budget.release(want);
        }
        if let Some(found) = self.window(source, budget, stop, request) {
            return found;
        }
        let first = head.saturating_sub(base) / cluster_size;
        let start = base.saturating_add(first.saturating_mul(cluster_size));
        let last = head.saturating_add(span).min(extent_end);
        let count = (last.saturating_sub(start) / cluster_size).saturating_add(1);
        let want = gap_flag_bytes(count);
        if budget
            .try_reserve(want, "B-06 gap flags for one head")
            .unwrap_or(false)
        {
            let guard = BudgetGuard::assume(budget, want);
            if let Some(flags) =
                gap_cluster_flags(source, start, cluster_size, count, stop, deadline)
            {
                return (Arc::new(flags), Some(guard));
            }
        }
        (Arc::new(GapFlags::empty(base, cluster_size)), None)
    }

    /// D-144 (LZ-16): the block-aligned window holding `head` and every
    /// cluster up to `head + span`, from the cache or newly computed. A
    /// complete window is cached, evicting the oldest past
    /// [`GAP_FLAG_WINDOWS`]; one cut short by the deadline is returned with
    /// its guard and not cached. `None` when it cannot be charged.
    fn window<'b>(
        &mut self,
        source: &dyn ImageSource,
        budget: &'b MemoryBudget,
        stop: &Stop,
        request: &GapFlagRequest,
    ) -> Option<(Arc<GapFlags>, Option<BudgetGuard<'b>>)> {
        let (base, cluster_size, extent_end) = request.key;
        let block = request.span.div_ceil(cluster_size).max(1);
        let last = extent_end.saturating_sub(base) / cluster_size;
        let first = request.head.saturating_sub(base) / cluster_size / block * block;
        if first > last {
            return None;
        }
        let count = block
            .saturating_mul(2)
            .min(last.saturating_sub(first).saturating_add(1));
        let start = base.checked_add(first.checked_mul(cluster_size)?)?;
        let window_key = (request.key, start, count);
        if let Some(index) = self.windows.iter().position(|(k, _, _)| *k == window_key) {
            let entry = self.windows.remove(index)?;
            let flags = Arc::clone(&entry.1);
            self.windows.push_back(entry);
            return Some((flags, None));
        }
        let want = gap_flag_bytes(count);
        let mut reserved = budget
            .try_reserve(want, "caching B-06 gap flags for nearby heads")
            .unwrap_or(false);
        if !reserved && !self.windows.is_empty() {
            while let Some((_, _, held)) = self.windows.pop_front() {
                self.release_window(budget, held);
            }
            reserved = budget
                .try_reserve(want, "caching B-06 gap flags for nearby heads")
                .unwrap_or(false);
        }
        if !reserved {
            return None;
        }
        let Some(flags) =
            gap_cluster_flags(source, start, cluster_size, count, stop, request.deadline)
        else {
            budget.release(want);
            return None;
        };
        let flags = Arc::new(flags);
        if flags.filler.len() as u64 != count {
            // Cut short by the deadline: usable for this head only.
            return Some((flags, Some(BudgetGuard::assume(budget, want))));
        }
        let held = flags.bytes().min(want);
        budget.release(want - held);
        if self.windows.len() >= GAP_FLAG_WINDOWS {
            if let Some((_, _, old)) = self.windows.pop_front() {
                self.release_window(budget, old);
            }
        }
        self.bytes = self.bytes.saturating_add(held);
        self.windows
            .push_back((window_key, Arc::clone(&flags), held));
        Some((flags, None))
    }

    fn release_window(&mut self, budget: &MemoryBudget, held: u64) {
        self.bytes = self.bytes.saturating_sub(held);
        budget.release(held);
    }
}

/// Compute a CRC-32 over `ctype` and a byte range split across two sources.
/// `prefix` is the head slice, `tail` the first bytes at the candidate tail
/// offset. Each hasher carries an explicit byte count so `Hasher::combine`
/// reproduces a contiguous CRC without concatenating the bytes.
fn png_split_crc(ctype: &[u8; 4], prefix: &[u8], tail: &[u8]) -> u32 {
    let mut head_crc = Hasher::new();
    head_crc.update(ctype);
    head_crc.update(prefix);
    let mut tail_crc = Hasher::new();
    tail_crc.update(tail);
    head_crc.combine(&tail_crc);
    head_crc.finalize()
}

fn push_png_join(
    ctx: &CandidateJoinsCtx<'_>,
    out: &mut Vec<FragmentJoin>,
    seen: &mut HashSet<(u64, u64, u64)>,
    cut_rel: usize,
    tail_start: u64,
    footer_end: u64,
    gap_clusters: u64,
) {
    let Some(cut_abs) = ctx.cand.offset.checked_add(cut_rel as u64) else {
        return;
    };
    if tail_start <= cut_abs || !seen.insert((cut_abs, tail_start, footer_end)) {
        return;
    }
    out.push(FragmentJoin {
        cut: cut_abs,
        tail_start,
        footer_end,
        gap_clusters,
        gap_matches: gap_clusters,
        png_oracle: true,
    });
}

/// Read the bounded head once and locate its first chunk-level CRC gap.
fn png_crc_head(ctx: &CandidateJoinsCtx<'_>) -> Option<(PngCrcGap, Vec<u8>)> {
    let Ok(cluster) = usize::try_from(ctx.fs.cluster_size) else {
        return None;
    };
    if cluster == 0 {
        return None;
    }
    let full_span = ctx.cand.extent_end.saturating_sub(ctx.cand.offset);
    let head_span = ctx.opts.max_size.min(full_span);
    let cap = PNG_ORACLE_HEAD_CAP.min(head_span).max(16);
    let Ok(head_len) = usize::try_from(cap) else {
        return None;
    };
    if head_len < 16 || !range_covered(ctx.extents, ctx.cand.offset, ctx.cand.offset + cap) {
        return None;
    }
    let mut head = Vec::new();
    if head.try_reserve_exact(head_len).is_err() {
        return None;
    }
    head.resize(head_len, 0u8);
    if read_exact_at(ctx.source, &mut head, ctx.cand.offset).is_err() {
        return None;
    }
    png_first_crc_gap(&head, head.len()).map(|gap| (gap, head))
}

struct PngBrokenSpec<'a> {
    head: &'a [u8],
    data_start: usize,
    chunk_len: usize,
    ctype: [u8; 4],
    stored_crc: Option<u32>,
}

fn png_broken_joins(
    ctx: &CandidateJoinsCtx<'_>,
    spec: &PngBrokenSpec<'_>,
    footers: &[u64],
    out: &mut Vec<FragmentJoin>,
    seen: &mut HashSet<(u64, u64, u64)>,
    limit: usize,
) {
    if spec.chunk_len > PNG_ORACLE_CHUNK_CAP {
        return;
    }
    let Ok(cluster) = usize::try_from(ctx.fs.cluster_size) else {
        return;
    };
    let chunk_data_end = spec.data_start.saturating_add(spec.chunk_len);
    // The split may fall inside the chunk data *or* inside its four trailing
    // CRC bytes. In the latter case the prefix already holds the whole payload,
    // so any cut after `data_start` is still valid.
    let chunk_end = chunk_data_end.saturating_add(4);
    let first_rel = spec.data_start.div_ceil(cluster).saturating_mul(cluster);
    let last_rel = chunk_end.min(spec.head.len()) / cluster * cluster;
    let mut cut_rel = first_rel;
    let mut cuts = 0usize;
    while cut_rel <= last_rel && cuts < PNG_ORACLE_CUT_CAP {
        cuts += 1;
        if cut_rel >= spec.data_start && cut_rel < chunk_end {
            let prefix = spec.head.get(spec.data_start..cut_rel).unwrap_or(&[]);
            let suffix_len = chunk_data_end.saturating_sub(cut_rel);
            let crc_rel = chunk_end.saturating_sub(cut_rel);
            for gap in 1..=ctx.opts.max_gap {
                if ctx.stop.check() || out.len() >= limit {
                    return;
                }
                let Some(gap_bytes) = ctx.fs.cluster_size.checked_mul(gap) else {
                    break;
                };
                let Some(cut_abs) = ctx.cand.offset.checked_add(cut_rel as u64) else {
                    break;
                };
                let Some(tail_start) = cut_abs.checked_add(gap_bytes) else {
                    break;
                };
                let Some(footer_end) = footers
                    .iter()
                    .copied()
                    .filter(|&end| end > tail_start)
                    .take(PNG_ORACLE_FOOTERS)
                    .find(|&end| end.saturating_sub(tail_start) <= ctx.opts.max_size)
                else {
                    continue;
                };
                let need = crc_rel;
                let need_u64 = u64::try_from(need).unwrap_or(u64::MAX);
                let tail_end = tail_start.saturating_add(need_u64);
                if need == 0
                    || need > PNG_ORACLE_CHUNK_CAP.saturating_add(4)
                    || tail_end.saturating_sub(tail_start) != need_u64
                    || !range_covered(ctx.extents, ctx.cand.offset, cut_abs)
                    || !range_covered(ctx.extents, tail_start, tail_end)
                {
                    continue;
                }
                let mut tail = vec![0u8; need];
                if read_exact_at(ctx.source, &mut tail, tail_start).is_err() {
                    continue;
                }
                let Some(stored) = spec.stored_crc.or_else(|| {
                    tail.get(suffix_len..crc_rel)
                        .and_then(|bytes| <[u8; 4]>::try_from(bytes).ok())
                        .map(u32::from_be_bytes)
                }) else {
                    continue;
                };
                let suffix = tail.get(..suffix_len).unwrap_or(&[]);
                if png_split_crc(&spec.ctype, prefix, suffix) == stored {
                    push_png_join(ctx, out, seen, cut_rel, tail_start, footer_end, gap);
                }
            }
        }
        let Some(next) = cut_rel.checked_add(cluster) else {
            break;
        };
        cut_rel = next;
    }
}

fn png_boundary_joins(
    ctx: &CandidateJoinsCtx<'_>,
    footers: &[u64],
    last_chunk_end: usize,
    out: &mut Vec<FragmentJoin>,
    seen: &mut HashSet<(u64, u64, u64)>,
    limit: usize,
) {
    let Ok(cluster) = usize::try_from(ctx.fs.cluster_size) else {
        return;
    };
    let full_span = ctx.cand.extent_end.saturating_sub(ctx.cand.offset);
    let head_span = ctx.opts.max_size.min(full_span);
    // A cut exactly on a chunk boundary leaves no failing chunk. The next
    // header must parse, be plausibly sized and fit before IEND.
    let mut cut_rel = last_chunk_end / cluster * cluster;
    for _ in 0..2usize {
        for gap in 1..=ctx.opts.max_gap {
            if ctx.stop.check() || out.len() >= limit {
                return;
            }
            let Some(gap_bytes) = ctx.fs.cluster_size.checked_mul(gap) else {
                break;
            };
            let Some(cut_abs) = ctx.cand.offset.checked_add(cut_rel as u64) else {
                break;
            };
            let Some(tail_start) = cut_abs.checked_add(gap_bytes) else {
                break;
            };
            if tail_start.saturating_sub(ctx.cand.offset) > head_span {
                continue;
            }
            let Some(footer_end) = footers
                .iter()
                .copied()
                .filter(|&end| end > tail_start)
                .take(PNG_ORACLE_FOOTERS)
                .find(|&end| end.saturating_sub(tail_start) <= ctx.opts.max_size)
            else {
                continue;
            };
            let mut header = [0u8; 12];
            if !range_covered(ctx.extents, ctx.cand.offset, cut_abs)
                || !range_covered(ctx.extents, tail_start, tail_start.saturating_add(12))
                || read_exact_at(ctx.source, &mut header, tail_start).is_err()
                || !png_chunk_header_plausible(&header)
            {
                continue;
            }
            let len = u32::from_be_bytes(
                header
                    .get(0..4)
                    .and_then(|bytes| <[u8; 4]>::try_from(bytes).ok())
                    .unwrap_or([0; 4]),
            ) as u64;
            if footer_end.saturating_sub(tail_start) < len.saturating_add(12) {
                continue;
            }
            push_png_join(ctx, out, seen, cut_rel, tail_start, footer_end, gap);
        }
        if cut_rel < cluster {
            break;
        }
        cut_rel -= cluster;
    }
}

fn png_crc_joins(ctx: &CandidateJoinsCtx<'_>, footers: &[u64]) -> Vec<FragmentJoin> {
    let mut out = Vec::new();
    if ctx.cand.kind != FileType::Png
        || footers.is_empty()
        || ctx.opts.validate != ValidationMode::Decode
    {
        return out;
    }
    let Some((gap_kind, head)) = png_crc_head(ctx) else {
        return out;
    };
    let limit = ctx.opts.max_frag_candidates.saturating_mul(2).max(64);
    let mut seen: HashSet<(u64, u64, u64)> = HashSet::new();
    match gap_kind {
        PngCrcGap::Broken {
            data_start,
            chunk_len,
            ctype,
            stored_crc,
        } => png_broken_joins(
            ctx,
            &PngBrokenSpec {
                head: &head,
                data_start,
                chunk_len,
                ctype,
                stored_crc,
            },
            footers,
            &mut out,
            &mut seen,
            limit,
        ),
        PngCrcGap::Boundary { last_chunk_end } => {
            png_boundary_joins(ctx, footers, last_chunk_end, &mut out, &mut seen, limit)
        }
    }
    out
}

/// H-39: keep only the best `limit` filler joins by [`join_rank`]. This is
/// exactly equivalent to enumerating every join, sorting and truncating: a
/// candidate ranked after the current worst retained one can never enter the
/// final prefix.
fn offer_join(pool: &mut BinaryHeap<RankedJoin>, limit: usize, join: FragmentJoin) {
    let ranked = RankedJoin {
        rank: join_rank(&join),
        join,
    };
    if pool.len() < limit {
        pool.push(ranked);
    } else if pool.peek().is_some_and(|worst| ranked.rank < worst.rank) {
        pool.pop();
        pool.push(ranked);
    }
}

struct GapJoinCtx<'a, 'b> {
    ctx: &'a CandidateJoinsCtx<'b>,
    head_span: u64,
    flags: &'a GapFlags,
}

/// Enumerate the gaps in front of one plausible tail, offering each candidate
/// to the bounded pool. H-39: for a fixed tail, `unexplained_gap = gap -
/// matches` is monotone non-decreasing as the cut moves backwards (each extra
/// cluster adds one to `gap` and at most one to `matches`). Once it exceeds the
/// worst rank still retained, no later gap can enter the final top-K.
fn tail_gap_joins(
    g: &GapJoinCtx<'_, '_>,
    footer_end: u64,
    tail_start: u64,
    pool: &mut BinaryHeap<RankedJoin>,
    limit: usize,
) {
    let ctx = g.ctx;
    let worst_unexplained = if pool.len() >= limit {
        pool.peek().map(|worst| worst.rank.1)
    } else {
        None
    };
    for gap in 1..=ctx.opts.max_gap {
        if ctx.stop.check() {
            break;
        }
        let Some(gap_bytes) = ctx.fs.cluster_size.checked_mul(gap) else {
            break;
        };
        let Some(cut) = tail_start.checked_sub(gap_bytes) else {
            break;
        };
        if cut <= ctx.cand.offset || cut.saturating_sub(ctx.cand.offset) > g.head_span {
            continue;
        }
        if !range_covered(ctx.extents, ctx.cand.offset, cut) {
            continue;
        }
        let gap_matches = gap_cluster_matches(g.flags, cut, tail_start);
        if let Some(worst) = worst_unexplained {
            if gap.saturating_sub(gap_matches) > worst {
                break;
            }
        }
        // A real split has file data on both sides of the gap. A sub-gap of
        // filler extends the head into zeros, and a tail that begins with
        // filler is not a file remainder. The head's own first cluster and a
        // short tail's zero padding are exempt: compact fixtures use
        // repeated-byte markers.
        let previous = cut.saturating_sub(ctx.fs.cluster_size);
        let head_has_room = previous >= ctx.cand.offset.saturating_add(ctx.fs.cluster_size);
        let tail_spans_cluster = footer_end.saturating_sub(tail_start) >= ctx.fs.cluster_size;
        if (head_has_room && g.flags.filler(previous))
            || (tail_spans_cluster && g.flags.filler(tail_start))
        {
            continue;
        }
        offer_join(
            pool,
            limit,
            FragmentJoin {
                cut,
                tail_start,
                footer_end,
                gap_clusters: gap,
                gap_matches,
                png_oracle: false,
            },
        );
    }
}

fn filler_candidate_joins(ctx: &CandidateJoinsCtx<'_>, footers: &[u64]) -> Vec<FragmentJoin> {
    let mut joins = Vec::new();
    if ctx.fs.cluster_size == 0 || !is_cluster_boundary(ctx.cand.offset, ctx.fs) {
        return joins;
    }
    // H-39: the same tail start is probed once per footer that can follow it.
    // A bounded memo avoids millions of identical 32-byte reads without
    // changing which joins are considered. Keep the first offsets once full:
    // footers are visited in ascending order, so later footers reuse exactly
    // those probes; evicting would destroy the useful part of the memo.
    const TAIL_PROBE_CACHE: usize = 8192;
    let mut tail_probe: HashMap<u64, bool> = HashMap::new();
    let base = cluster_base(ctx.fs);
    let available = ctx.cand.extent_end.saturating_sub(ctx.cand.offset);
    let head_span = ctx.opts.max_size.min(available);
    let max_tail_clusters = (ctx.opts.max_size / ctx.fs.cluster_size).max(1);
    let join_pool_limit = ctx.opts.max_frag_candidates.max(1);
    let mut pool: BinaryHeap<RankedJoin> = BinaryHeap::with_capacity(join_pool_limit);
    let (flags, _flags_permit) = ctx.gap_flags.borrow_mut().flags(ctx, base, head_span);

    let mut checked = 0u64;
    for &footer_end in footers {
        if ctx.stop.check() {
            break;
        }
        if footer_end <= ctx.cand.offset.saturating_add(ctx.fs.cluster_size) {
            continue;
        }
        let end_before_footer = footer_end.saturating_sub(1);
        if end_before_footer < base {
            continue;
        }
        let mut tail_start = base
            .checked_add((end_before_footer - base) / ctx.fs.cluster_size * ctx.fs.cluster_size)
            .unwrap_or(base);
        for _tail_clusters in 1..=max_tail_clusters {
            checked = checked.wrapping_add(1);
            if checked % 4096 == 0 && (ctx.stop.check() || Instant::now() >= ctx.frag_deadline) {
                break;
            }
            if tail_start <= ctx.cand.offset.saturating_add(ctx.fs.cluster_size)
                || tail_start.saturating_sub(ctx.cand.offset) > head_span
            {
                break;
            }
            let tail_len = footer_end - tail_start;
            if tail_len > ctx.opts.max_size {
                break;
            }
            let plausible = match tail_probe.get(&tail_start) {
                Some(plausible) => *plausible,
                None => {
                    let plausible = flags
                        .tail_plausible(tail_start)
                        .unwrap_or_else(|| tail_window_plausible(ctx.source, tail_start));
                    if tail_probe.len() < TAIL_PROBE_CACHE {
                        tail_probe.insert(tail_start, plausible);
                    }
                    plausible
                }
            };
            if plausible && range_covered(ctx.extents, tail_start, footer_end) {
                let gap_ctx = GapJoinCtx {
                    ctx,
                    head_span,
                    flags: &flags,
                };
                tail_gap_joins(&gap_ctx, footer_end, tail_start, &mut pool, join_pool_limit);
            }
            let Some(previous) = tail_start.checked_sub(ctx.fs.cluster_size) else {
                break;
            };
            tail_start = previous;
        }
    }
    joins.extend(pool.into_iter().map(|ranked| ranked.join));
    // The pool holds the best prefix in heap order; sort it back into the
    // deterministic rank order the join attempt pass consumes.
    joins.sort_by_key(join_rank);
    joins
}

fn candidate_joins(ctx: &CandidateJoinsCtx<'_>, footers: &[u64]) -> Vec<FragmentJoin> {
    if ctx.fs.cluster_size == 0 || !is_cluster_boundary(ctx.cand.offset, ctx.fs) {
        return Vec::new();
    }
    let mut joins = filler_candidate_joins(ctx, footers);
    if ctx.opts.fragment_recovery {
        // H-30: high-entropy gaps are outside the original filler/header
        // classes but are explained by a PNG chunk CRC. These candidates are
        // ranked ahead of the weaker local signals above.
        joins.extend(png_crc_joins(ctx, footers));
    }
    // A real split leaves filler (or another file's header) in the gap, while
    // a footer-only splice cuts ordinary bytes out of one contiguous file.
    // Rank the explained gaps first, then prefer small gaps and early tails so
    // the deterministic work-unit budget reaches the real split.
    joins.sort_by_key(join_rank);
    joins.truncate(ctx.opts.max_frag_candidates);
    joins
}

/// Cheap rejection before the expensive head probe: if no footer can possibly
/// follow a tail within the configured gap and size bounds, the candidate is
/// not a B-06 head.
fn has_plausible_footer(
    cand: &Candidate,
    fs: &FsInfo,
    footers: &[u64],
    opts: &ScanOptions,
) -> bool {
    if footers.is_empty() || fs.cluster_size == 0 || !is_cluster_boundary(cand.offset, fs) {
        return false;
    }
    let Some(first_cut) = next_cluster_boundary(cand.offset.saturating_add(1), fs) else {
        return false;
    };
    let max_footer = cand
        .offset
        .saturating_add(opts.max_size)
        .saturating_add(opts.max_gap.saturating_mul(fs.cluster_size))
        .saturating_add(opts.max_size);
    footers
        .iter()
        .any(|&end| end > first_cut.saturating_add(fs.cluster_size) && end <= max_footer)
}

/// Deep-validation result for a candidate before it is used as a B-06 head.
///
/// H-29 makes the work-unit budget authoritative, so head selection is a
/// counted work item like a join attempt. The probe never changes the normal
/// carve output; it only decides whether the contiguous bytes already decode.
#[derive(Debug)]
struct HeadProbe {
    deep_valid: bool,
    skipped_budget: Option<(u64, u64)>,
    work_limit: Option<WorkLimit>,
}

fn head_probe_miss() -> HeadProbe {
    HeadProbe {
        deep_valid: false,
        skipped_budget: None,
        work_limit: None,
    }
}

fn head_probe_skipped_budget(offset: u64, needed: u64) -> HeadProbe {
    HeadProbe {
        deep_valid: false,
        skipped_budget: Some((offset, needed)),
        work_limit: None,
    }
}

fn head_probe_work_limit(cand: &Candidate, examined: u64, limit: u64) -> HeadProbe {
    HeadProbe {
        deep_valid: false,
        skipped_budget: None,
        work_limit: Some((cand.offset, cand.kind, examined, limit)),
    }
}

fn head_quality_ok(analysis: &Analysis, bytes_len: usize, opts: &ScanOptions) -> bool {
    analysis.end != 0
        && analysis.end <= bytes_len
        && analysis.complete
        && analysis.score >= opts.min_score
        && (analysis.end as u64) >= opts.min_size
}

fn head_deep_valid(detail: &ValidationDetail, analysis: &Analysis) -> bool {
    detail.validation == Validation::Decoded
        && Validity::from_legacy(detail.validation, analysis.status(false)) == Validity::Verified
}

/// H-30: a PNG head split inside a chunk fails deep validation but still has a
/// strong candidate oracle. Probe only the bytes already read for the head; a
/// matching gap marks this head as requiring a join attempt instead of being
/// discarded as an ordinary truncated carve.
fn png_head_needs_crc_join(source: &dyn ImageSource, cand: &Candidate, opts: &ScanOptions) -> bool {
    if !opts.fragment_recovery
        || cand.kind != FileType::Png
        || opts.validate != ValidationMode::Decode
    {
        return false;
    }
    let available = cand.extent_end.saturating_sub(cand.offset);
    let span = available.min(opts.max_size).clamp(16, PNG_ORACLE_HEAD_CAP);
    let Ok(len) = usize::try_from(span) else {
        return false;
    };
    let mut head = vec![0u8; len];
    if read_exact_at(source, &mut head, cand.offset).is_err() {
        return false;
    }
    matches!(
        png_first_crc_gap(&head, len),
        Some(PngCrcGap::Broken { .. }) | Some(PngCrcGap::Boundary { .. })
    )
}

/// Successful B-06 head analysis: quality gate, cache lookup and deep
/// validation. Grouped to keep `deep_validate_head` below the A-10 limit.
struct HeadValidationCtx<'a, 'b> {
    cand: &'a Candidate,
    opts: &'a ScanOptions,
    budget: &'b MemoryBudget,
    work: &'a mut WorkCounter,
    work_limit: u64,
    validated_heads: &'a mut HashMap<String, bool>,
    known_hash: Option<&'a str>,
    bytes: &'a [u8],
    analysis: &'a Analysis,
}

fn finish_head_validation(ctx: HeadValidationCtx<'_, '_>) -> Result<HeadProbe> {
    let HeadValidationCtx {
        cand,
        opts,
        budget,
        work,
        work_limit,
        validated_heads,
        known_hash,
        bytes,
        analysis,
    } = ctx;
    if !head_quality_ok(analysis, bytes.len(), opts) {
        return Ok(head_probe_miss());
    }
    let Some(carved) = bytes.get(..analysis.end) else {
        return Ok(head_probe_miss());
    };
    let validated = analysis.end as u64;
    let digest = known_hash.map_or_else(|| sha256_hex(carved), str::to_string);
    if let Some(&deep_valid) = validated_heads.get(&digest) {
        return Ok(HeadProbe {
            deep_valid,
            skipped_budget: None,
            work_limit: None,
        });
    }
    if !work.add(validated) {
        return Ok(head_probe_work_limit(
            cand,
            work.used().saturating_add(validated),
            work_limit,
        ));
    }
    let limits = ValidationLimits::new(opts.max_validator_memory.min(budget.limit()));
    test_panic_probe(cand.offset, "bgc_head_validate");
    let meter = work.meter();
    let detail = validate_deep_detail_meter(cand.kind, carved, analysis, limits, Some(&meter));
    work.absorb(&meter);
    let Ok(detail) = detail else {
        return Ok(head_probe_work_limit(cand, work.used(), work_limit));
    };
    let deep_valid = head_deep_valid(&detail, analysis);
    validated_heads.insert(digest, deep_valid);
    Ok(HeadProbe {
        deep_valid,
        skipped_budget: None,
        work_limit: None,
    })
}

fn deep_validate_head(
    source: &dyn ImageSource,
    cand: &Candidate,
    opts: &ScanOptions,
    budget: &MemoryBudget,
    stop: &Stop,
    validated_heads: &mut HashMap<String, bool>,
    known_hash: Option<&str>,
) -> Result<HeadProbe> {
    let available = cand.extent_end.saturating_sub(cand.offset);
    let hard_limit = available.min(opts.max_size);
    if hard_limit < 16 {
        return Ok(head_probe_miss());
    }
    let work_limit = effective_max_work(opts);
    let mut work = WorkCounter::new(work_limit);
    let limits = ValidationLimits::new(opts.max_validator_memory.min(budget.limit()));
    let mut buf_len = hard_limit.min(64 * 1024);
    let mut guard = match BudgetGuard::reserve_interruptible(
        budget,
        buf_len,
        "deep-validating a B-06 head",
        stop,
    ) {
        Ok(guard) => guard,
        Err(BudgetWaitError::Interrupted) => return Ok(head_probe_miss()),
        Err(BudgetWaitError::TooLarge(_)) => {
            return Ok(head_probe_skipped_budget(cand.offset, buf_len));
        }
        Err(error) => return Err(error.into()),
    };
    let mut bytes = Vec::new();
    let len = usize::try_from(buf_len).unwrap_or(usize::MAX);
    if bytes.try_reserve_exact(len).is_err() {
        return Ok(head_probe_miss());
    }
    bytes.resize(len, 0u8);

    loop {
        if stop.check() {
            return Ok(head_probe_miss());
        }
        let Some(dst) = bytes.get_mut(..buf_len as usize) else {
            return Ok(head_probe_miss());
        };
        read_exact_at(source, dst, cand.offset)
            .with_context(|| format!("cannot read B-06 head at {}", cand.offset))?;
        let read_len = buf_len;
        if !work.add(read_len) {
            return Ok(head_probe_work_limit(
                cand,
                work.used().saturating_add(read_len),
                work_limit,
            ));
        }
        let at_limit = buf_len >= hard_limit;
        test_panic_probe(cand.offset, "bgc_head_analyze");
        let meter = work.meter();
        let need = match bytes.get(..buf_len as usize) {
            Some(read_bytes) => analyze_with_limits_meter(
                cand.kind,
                read_bytes,
                at_limit,
                opts.pdf_eof,
                limits,
                Some(&meter),
            ),
            None => return Ok(head_probe_miss()),
        };
        work.absorb(&meter);
        match need {
            Need::Reject(_) => return Ok(head_probe_miss()),
            Need::WorkLimit => {
                return Ok(head_probe_work_limit(cand, work.used(), work_limit));
            }
            Need::More => {
                if at_limit {
                    return Ok(head_probe_miss());
                }
                let next = buf_len.saturating_mul(2).min(hard_limit);
                if next <= buf_len {
                    return Ok(head_probe_miss());
                }
                if next > budget.limit() {
                    return Ok(head_probe_skipped_budget(cand.offset, next));
                }
                drop(bytes);
                guard.release();
                guard = match BudgetGuard::reserve_interruptible(
                    budget,
                    next,
                    "growing a B-06 head buffer",
                    stop,
                ) {
                    Ok(guard) => guard,
                    Err(BudgetWaitError::Interrupted) => return Ok(head_probe_miss()),
                    Err(BudgetWaitError::TooLarge(_)) => {
                        return Ok(head_probe_skipped_budget(cand.offset, next));
                    }
                    Err(error) => return Err(error.into()),
                };
                bytes = Vec::new();
                let next_len = usize::try_from(next).unwrap_or(usize::MAX);
                if bytes.try_reserve_exact(next_len).is_err() {
                    return Ok(head_probe_miss());
                }
                bytes.resize(next_len, 0u8);
                buf_len = next;
            }
            Need::Analyzed(analysis) => {
                return finish_head_validation(HeadValidationCtx {
                    cand,
                    opts,
                    budget,
                    work: &mut work,
                    work_limit,
                    validated_heads,
                    known_hash,
                    bytes: &bytes,
                    analysis: &analysis,
                });
            }
        }
    }
}

fn join_none() -> JoinAttempt {
    JoinAttempt {
        data: None,
        deep_checked: false,
        skipped_budget: None,
        work_limit: None,
    }
}

fn join_skipped_budget(offset: u64, total: u64) -> JoinAttempt {
    JoinAttempt {
        data: None,
        deep_checked: false,
        skipped_budget: Some((offset, total)),
        work_limit: None,
    }
}

fn join_work_limit(cand: &Candidate, examined: u64, limit: u64, deep_checked: bool) -> JoinAttempt {
    JoinAttempt {
        data: None,
        deep_checked,
        skipped_budget: None,
        work_limit: Some((cand.offset, cand.kind, examined, limit)),
    }
}

fn junction_analysis(
    analysis: &Analysis,
    bytes_len: usize,
    tail_len: u64,
    min_score: u8,
    head_len: u64,
) -> Option<(usize, u64)> {
    if !analysis.complete || analysis.end == 0 || analysis.end > bytes_len {
        return None;
    }
    if analysis.score < min_score {
        return None;
    }
    match analysis.end.checked_sub(head_len as usize) {
        Some(v) if v > 0 && v as u64 <= tail_len => Some((analysis.end, v as u64)),
        _ => None,
    }
}

/// Inputs to one B-06 stitch record, grouped for H-22 without changing the
/// order in which fragment notes, hashes and validation checks are assembled.
struct JoinedCarvedSpec<'a> {
    cand: &'a Candidate,
    join: &'a FragmentJoin,
    analysis: Analysis,
    bytes: &'a [u8],
    detail: ValidationDetail,
    validation: Validation,
    status: Status,
    validity: Validity,
    head_len: u64,
    used_tail: u64,
}

fn joined_carved_data(spec: JoinedCarvedSpec<'_>) -> CarvedData {
    let JoinedCarvedSpec {
        cand,
        join,
        mut analysis,
        bytes,
        detail,
        validation,
        status,
        validity,
        head_len,
        used_tail,
    } = spec;
    analysis.notes.push(format!(
        "B-06 deep-validated 2 fragments with a {} cluster gap",
        join.gap_clusters
    ));
    let confidence = analysis.score;
    let sha256 = sha256_hex(bytes);
    let fragments = vec![
        Fragment {
            offset: cand.offset,
            len: head_len,
        },
        Fragment {
            offset: join.tail_start,
            len: used_tail,
        },
    ];
    let output_len = analysis.end as u64;
    let ValidationDetail {
        notes: validation_notes,
        checks: detail_checks,
        validated_bytes,
        ..
    } = detail;
    let mut validation_checks =
        base_validity_checks(cand.kind, validation, status, &validation_notes);
    validation_checks.extend(detail_checks);
    CarvedData {
        candidate: cand.clone(),
        tail_trimmed_bytes: 0,
        payload: PayloadSpec::Join {
            fragments: fragments.clone(),
        },
        output_len,
        analysis,
        sha256,
        sha256_original: None,
        repaired: false,
        repair_suffix: Vec::new(),
        repair_replacement: None,
        recovered_rows: None,
        total_rows: None,
        validation,
        validity,
        validation_notes,
        validated_bytes,
        validation_checks,
        fragments,
        checks: None,
        confidence: Some(confidence),
        alternatives: None,
        join: None,
        join_alternatives: None,
    }
}

fn try_fragment_join(
    source: &dyn ImageSource,
    cand: &Candidate,
    join: &FragmentJoin,
    opts: &ScanOptions,
    budget: &MemoryBudget,
    stop: Option<&Stop>,
) -> Result<JoinAttempt> {
    let head_len = join.cut.saturating_sub(cand.offset);
    let tail_len = join.footer_end.saturating_sub(join.tail_start);
    if head_len == 0 || tail_len == 0 {
        return Ok(join_none());
    }
    let total = match head_len.checked_add(tail_len) {
        Some(v) if v <= opts.max_size => v,
        _ => return Ok(join_none()),
    };
    let _guard = match stop {
        Some(stop) => match BudgetGuard::reserve_interruptible(
            budget,
            total,
            "allocating a B-06 stitch buffer",
            stop,
        ) {
            Ok(guard) => guard,
            Err(BudgetWaitError::Interrupted) => return Ok(join_none()),
            Err(BudgetWaitError::TooLarge(_)) => {
                return Ok(join_skipped_budget(cand.offset, total));
            }
            Err(error) => return Err(error.into()),
        },
        None => match BudgetGuard::reserve(budget, total, "allocating a B-06 stitch buffer") {
            Ok(guard) => guard,
            Err(_) => return Ok(join_skipped_budget(cand.offset, total)),
        },
    };
    let work_limit = effective_max_work(opts);
    let mut work = WorkCounter::new(work_limit);
    let limits = ValidationLimits::new(opts.max_validator_memory.min(budget.limit()));
    if !work.add(total) {
        return Ok(join_work_limit(
            cand,
            work.used().saturating_add(total),
            work_limit,
            false,
        ));
    }
    let capacity = usize::try_from(total).unwrap_or(usize::MAX);
    let mut bytes = vec![0u8; capacity];
    let Some(head_buf) = bytes.get_mut(..head_len as usize) else {
        return Ok(join_none());
    };
    read_exact_at(source, head_buf, cand.offset)
        .with_context(|| format!("cannot read B-06 head at {}", cand.offset))?;
    let Some(tail_buf) = bytes.get_mut(head_len as usize..total as usize) else {
        return Ok(join_none());
    };
    read_exact_at(source, tail_buf, join.tail_start)
        .with_context(|| format!("cannot read B-06 tail at {}", join.tail_start))?;

    let meter = work.meter();
    let need =
        analyze_with_limits_meter(cand.kind, &bytes, true, opts.pdf_eof, limits, Some(&meter));
    work.absorb(&meter);
    let analysis = match need {
        Need::Analyzed(analysis) => analysis,
        Need::WorkLimit => {
            return Ok(join_work_limit(cand, work.used(), work_limit, false));
        }
        _ => return Ok(join_none()),
    };
    let Some((end, used_tail)) =
        junction_analysis(&analysis, bytes.len(), tail_len, opts.min_score, head_len)
    else {
        return Ok(join_none());
    };
    bytes.truncate(end);
    let validated = end as u64;
    if !work.add(validated) {
        return Ok(join_work_limit(
            cand,
            work.used().saturating_add(validated),
            work_limit,
            true,
        ));
    }
    let limits = ValidationLimits::new(opts.max_validator_memory.min(budget.limit()));
    let meter = work.meter();
    let detail = validate_deep_detail_meter(cand.kind, &bytes, &analysis, limits, Some(&meter));
    work.absorb(&meter);
    let Ok(detail) = detail else {
        return Ok(join_work_limit(cand, work.used(), work_limit, true));
    };
    // H-29 supersedes the stage-1 PDF exception from E-1 for B-06: a stitch
    // is emitted only when the authoritative honesty label is `verified`.
    let status = analysis.status(false);
    let validation = detail.validation;
    let validity = Validity::from_legacy(validation, status);
    if validity != Validity::Verified {
        return Ok(JoinAttempt {
            data: None,
            deep_checked: true,
            skipped_budget: None,
            work_limit: None,
        });
    }
    let data = joined_carved_data(JoinedCarvedSpec {
        cand,
        join,
        analysis,
        bytes: &bytes,
        detail,
        validation,
        status,
        validity,
        head_len,
        used_tail,
    });
    Ok(JoinAttempt {
        data: Some(data),
        deep_checked: true,
        skipped_budget: None,
        work_limit: None,
    })
}

const MAX_FRAG_ALTERNATIVES: u64 = 16;
const MAX_JOIN_ATTEMPTS_PER_HEAD: usize = 32;

struct FragmentHeadClassification {
    required: HashMap<(u64, FileType), bool>,
    force: HashMap<(u64, FileType), bool>,
    contiguous_hashes: HashMap<(u64, FileType), String>,
    /// H-30: PNG heads whose already-read bytes contain a chunk-CRC oracle gap.
    png_crc_heads: HashSet<(u64, FileType)>,
}

fn classify_fragment_heads(
    source: &dyn ImageSource,
    candidates: &[Candidate],
    kept: &[CarvedData],
    volumes: &[FsInfo],
    opts: &ScanOptions,
    stop: &Stop,
) -> FragmentHeadClassification {
    let mut required: HashMap<(u64, FileType), bool> = candidates
        .iter()
        .map(|cand| ((cand.offset, cand.kind), true))
        .collect();
    // A suspicious contiguous carve is still a B-06 head even if the legacy
    // deep validator labels it `verified`: an interleaved splice can contain a
    // valid selected revision and a valid startxref while its bytes are wrong.
    let mut force: HashMap<(u64, FileType), bool> = candidates
        .iter()
        .map(|cand| ((cand.offset, cand.kind), true))
        .collect();
    for file in kept {
        let key = (file.candidate.offset, file.candidate.kind);
        let cluster_size =
            volume_at(volumes, file.candidate.offset).map_or(0, |fs| fs.cluster_size);
        let (needs_probe, forced) = if !file.fragments.is_empty()
            || file.repaired
            || !file.candidate.kind.supports_fragment_join()
        {
            (false, false)
        } else if file.analysis.status(file.repaired) != Status::Complete {
            (true, true)
        } else {
            let suspicious = contiguous_range_has_gap(
                source,
                cluster_size,
                file.candidate.offset,
                file.output_len,
                stop,
            ) || (file.candidate.kind == FileType::Pdf
                && (contiguous_range_has_multiple_footers(
                    source,
                    file.candidate.kind,
                    file.candidate.offset,
                    file.output_len,
                    stop,
                ) || footer_follows_carve(
                    source,
                    &file.candidate,
                    file.candidate.offset.saturating_add(file.output_len),
                    stop,
                )));
            (suspicious, suspicious)
        };
        required.insert(key, needs_probe);
        force.insert(key, forced);
    }
    // Reuse the digest already computed by the carve stage for unchanged
    // contiguous outputs. Duplicate copies then need no second read, hash or
    // decode, which keeps an ordinary image cheap while still deep-validating
    // every distinct head.
    let contiguous_hashes: HashMap<(u64, FileType), String> = kept
        .iter()
        .filter(|file| {
            !file.repaired
                && file.fragments.is_empty()
                && matches!(
                    file.payload,
                    PayloadSpec::Range { offset, len }
                        if offset == file.candidate.offset && len == file.output_len
                )
        })
        .map(|file| {
            (
                (file.candidate.offset, file.candidate.kind),
                file.sha256.clone(),
            )
        })
        .collect();
    let png_crc_heads = if opts.fragment_recovery {
        candidates
            .iter()
            .filter(|cand| png_head_needs_crc_join(source, cand, opts))
            .map(|cand| (cand.offset, cand.kind))
            .collect()
    } else {
        HashSet::new()
    };
    FragmentHeadClassification {
        required,
        force,
        contiguous_hashes,
        png_crc_heads,
    }
}

struct FragmentScanState {
    started: Instant,
    panicked: HashSet<(u64, FileType)>,
    successes: Vec<CarvedData>,
    successful_keys: HashSet<(u64, FileType)>,
    seen_hashes: HashSet<String>,
    work_units: usize,
    candidate_limit: bool,
    time_limit: bool,
    work_limits: Vec<WorkLimit>,
    validated_heads: HashMap<String, bool>,
}

impl FragmentScanState {
    fn new(
        started: Instant,
        kept: &[CarvedData],
        opts: &ScanOptions,
        internal_errors: &[InternalError],
    ) -> Self {
        // A candidate that already panicked in the carve stage is not probed a
        // second time; the single contained panic is enough evidence for the run.
        let panicked = internal_errors
            .iter()
            .map(|error| (error.offset, error.file_type))
            .collect();
        let seen_hashes = if opts.dedupe_hashes {
            kept.iter().map(|f| f.sha256.clone()).collect()
        } else {
            HashSet::new()
        };
        Self {
            started,
            panicked,
            successes: Vec::new(),
            successful_keys: HashSet::new(),
            seen_hashes,
            work_units: 0,
            candidate_limit: false,
            time_limit: false,
            work_limits: Vec::new(),
            validated_heads: HashMap::new(),
        }
    }

    fn work_budget(&self, opts: &ScanOptions) -> usize {
        // H-29: work units are authoritative. One head probe and one join
        // attempt each consume one unit of `--max-frag-candidates`. Wall-clock
        // time is only a safety net and is reported as nondeterministic.
        opts.max_frag_candidates
    }

    fn work_exhausted(&mut self, budget: usize) -> bool {
        if self.work_units >= budget {
            self.candidate_limit = true;
            true
        } else {
            false
        }
    }

    fn time_exhausted(&mut self, opts: &ScanOptions) -> bool {
        if self.started.elapsed() >= opts.frag_time_limit {
            self.time_limit = true;
            true
        } else {
            false
        }
    }

    /// H-39: absolute deadline for the fragment stage. Inner loops consult it
    /// so one head cannot overshoot the wall-clock safety net.
    fn deadline(&self, opts: &ScanOptions) -> Instant {
        self.started + opts.frag_time_limit
    }
}

/// Shared inputs for the first B-06 pass. Mutable outputs stay explicit at
/// the call site so work-budget and warning provenance remain auditable.
#[derive(Clone, Copy)]
struct FragmentProbeCtx<'a> {
    source: &'a dyn ImageSource,
    candidates: &'a [Candidate],
    volumes: &'a [FsInfo],
    opts: &'a ScanOptions,
    budget: &'a Arc<MemoryBudget>,
    stop: &'a Stop,
    classification: &'a FragmentHeadClassification,
}

fn probe_fragment_heads<'a>(
    ctx: &FragmentProbeCtx<'a>,
    state: &mut FragmentScanState,
    warnings: &mut Vec<Warning>,
    internal_errors: &mut Vec<InternalError>,
) -> Result<Vec<(&'a Candidate, &'a FsInfo)>> {
    let FragmentProbeCtx {
        source,
        candidates,
        volumes,
        opts,
        budget,
        stop,
        classification,
    } = *ctx;
    let mut heads = Vec::new();
    let work_budget = state.work_budget(opts);
    // Pass one: classify heads. Footer scanning is deliberately deferred until
    // at least one candidate fails deep validation, so an ordinary image never
    // pays for the fragment footer index.
    for cand in candidates {
        if stop.check() {
            break;
        }
        if state.work_exhausted(work_budget) {
            break;
        }
        if state.time_exhausted(opts) {
            break;
        }
        if state.panicked.contains(&(cand.offset, cand.kind)) {
            continue;
        }
        if !cand.kind.supports_fragment_join() {
            continue;
        }
        let Some(fs) = volume_at(volumes, cand.offset) else {
            continue;
        };
        if !is_cluster_boundary(cand.offset, fs) {
            continue;
        }
        let key = (cand.offset, cand.kind);
        if !classification.required.get(&key).copied().unwrap_or(true)
            && !classification.png_crc_heads.contains(&key)
        {
            continue;
        }
        let known_hash = classification.contiguous_hashes.get(&key);
        let cached_probe = known_hash
            .and_then(|hash| state.validated_heads.get(hash))
            .copied()
            .map(|deep_valid| HeadProbe {
                deep_valid,
                skipped_budget: None,
                work_limit: None,
            });
        if cached_probe.is_none() {
            state.work_units += 1;
        }
        let probe = match cached_probe {
            Some(probe) => probe,
            None => match catch_unwind(AssertUnwindSafe(|| {
                deep_validate_head(
                    source,
                    cand,
                    opts,
                    budget,
                    stop,
                    &mut state.validated_heads,
                    known_hash.map(String::as_str),
                )
            })) {
                Ok(Ok(v)) => v,
                Ok(Err(e)) => {
                    if opts.verbose {
                        crate::ui::negative(format_args!(
                            "B-06 head at {} failed: {e}",
                            cand.offset
                        ));
                    }
                    if e.to_string().contains("--max-memory") {
                        return Err(e);
                    }
                    continue;
                }
                Err(payload) => {
                    internal_errors.push(InternalError {
                        offset: cand.offset,
                        file_type: cand.kind,
                        message: panic_message(payload.as_ref()),
                    });
                    continue;
                }
            },
        };
        if let Some((offset, needed)) = probe.skipped_budget {
            warnings.push(Warning::new(
                "CANDIDATE_SKIPPED_BUDGET",
                format!(
                    "B-06 head at byte {} needs {} which exceeds --max-memory {}",
                    offset,
                    human_size(needed),
                    human_size(budget.limit())
                ),
            ));
        }
        if let Some(limit) = probe.work_limit {
            state.work_limits.push(limit);
        }
        if probe.skipped_budget.is_some()
            || probe.work_limit.is_some()
            || (probe.deep_valid
                && !classification.force.get(&key).copied().unwrap_or(false)
                && !classification.png_crc_heads.contains(&key))
        {
            // A clean contiguous copy that deep-validates is not a fragmented
            // head; a budget-limited probe cannot safely be classified either
            // way. A suspicious splice remains a head even when deep validation
            // accepts its selected revision.
            continue;
        }
        heads.push((cand, fs));
    }
    Ok(heads)
}

fn scan_fragment_footers(
    source: &dyn ImageSource,
    extents: &[Extent],
    heads: &[(&Candidate, &FsInfo)],
    opts: &ScanOptions,
    budget: &MemoryBudget,
    state: &FragmentScanState,
    warnings: &mut Vec<Warning>,
) -> (HashMap<FileType, Vec<u64>>, bool) {
    let mut found: HashMap<FileType, Vec<u64>> =
        opts.types.iter().map(|&kind| (kind, Vec::new())).collect();
    let mut footer_failed = false;
    // H-39: bound the footer scan to the union of the heads' usable windows.
    // A footer farther than `head + 2*max_size + max_gap*cluster` can never be
    // joined to any head (see `has_plausible_footer`), so limiting the scan
    // there preserves exactly the usable footer set.
    let scan_end = heads
        .iter()
        .filter_map(|(cand, fs)| {
            if fs.cluster_size == 0 {
                return None;
            }
            Some(
                cand.offset
                    .saturating_add(opts.max_size.saturating_mul(2))
                    .saturating_add(opts.max_gap.saturating_mul(fs.cluster_size))
                    .saturating_add(64),
            )
        })
        .max()
        .unwrap_or(0);
    if !heads.is_empty() && !state.time_limit {
        match find_footers(source, extents, &opts.types, opts, budget, scan_end) {
            Ok(footers) => found = footers,
            Err(e) => {
                warnings.push(Warning::new(
                    "FRAGMENT_FOOTER_SCAN_FAILED",
                    format!("fragment footer scan failed: {e}"),
                ));
                footer_failed = true;
            }
        }
    }
    (found, footer_failed)
}

/// Shared inputs for one head's bounded B-06 join attempts. Mutable outputs
/// remain explicit so the attempt, warning and panic order is unchanged.
#[derive(Clone, Copy)]
struct FragmentJoinCtx<'a> {
    source: &'a dyn ImageSource,
    cand: &'a Candidate,
    fs: &'a FsInfo,
    found: &'a HashMap<FileType, Vec<u64>>,
    extents: &'a [Extent],
    opts: &'a ScanOptions,
    budget: &'a Arc<MemoryBudget>,
    stop: &'a Stop,
    /// H-39: fragment-stage wall-clock safety net shared by the inner loops.
    frag_deadline: Instant,
    /// H-39: shared gap flags for all heads in the same volume extent.
    gap_flags: &'a RefCell<GapFlagCache>,
}

#[derive(Default)]
struct JoinAttemptState {
    work_budget: usize,
    checks: u64,
    alternatives: u64,
    head_attempts: usize,
    first_success: Option<CarvedData>,
    oracle_results: Vec<(FragmentJoin, JoinAlternative)>,
    oracle_hashes: HashSet<(u64, u64, String)>,
}

impl JoinAttemptState {
    fn new(work_budget: usize) -> Self {
        Self {
            work_budget,
            ..Self::default()
        }
    }

    fn limit_reached(&self, ctx: &FragmentJoinCtx<'_>, state: &mut FragmentScanState) -> bool {
        ctx.stop.check()
            || state.work_exhausted(self.work_budget)
            || self.head_attempts >= MAX_JOIN_ATTEMPTS_PER_HEAD
            || state.time_exhausted(ctx.opts)
    }

    fn done(&self) -> bool {
        self.alternatives >= MAX_FRAG_ALTERNATIVES
            || self.head_attempts >= MAX_JOIN_ATTEMPTS_PER_HEAD
    }
}

fn run_join_attempt(
    ctx: &FragmentJoinCtx<'_>,
    state: &mut FragmentScanState,
    warnings: &mut Vec<Warning>,
    internal_errors: &mut Vec<InternalError>,
    join: &FragmentJoin,
    attempt: &mut JoinAttemptState,
) -> Result<()> {
    let FragmentJoinCtx {
        source,
        cand,
        opts,
        budget,
        stop,
        ..
    } = *ctx;
    state.work_units += 1;
    attempt.head_attempts += 1;
    let outcome = match catch_unwind(AssertUnwindSafe(|| {
        try_fragment_join(source, cand, join, opts, budget, Some(stop))
    })) {
        Ok(Ok(v)) => v,
        Ok(Err(e)) => {
            if opts.verbose {
                crate::ui::negative(format_args!("B-06 join at {} failed: {e}", cand.offset));
            }
            if e.to_string().contains("--max-memory") {
                return Err(e);
            }
            return Ok(());
        }
        Err(payload) => {
            internal_errors.push(InternalError {
                offset: cand.offset,
                file_type: cand.kind,
                message: panic_message(payload.as_ref()),
            });
            return Ok(());
        }
    };
    if outcome.deep_checked {
        attempt.checks += 1;
    }
    if let Some(limit) = outcome.work_limit {
        state.work_limits.push(limit);
    }
    if let Some((offset, needed)) = outcome.skipped_budget {
        warnings.push(Warning::new(
            "CANDIDATE_SKIPPED_BUDGET",
            format!(
                "B-06 candidate at byte {} needs {} which exceeds --max-memory {}",
                offset,
                human_size(needed),
                human_size(budget.limit())
            ),
        ));
    }
    let Some(mut data) = outcome.data else {
        return Ok(());
    };
    attempt.alternatives = attempt.alternatives.saturating_add(1);
    if join.png_oracle && data.validity == Validity::Verified {
        // Record the geometry keyed by the generated bytes, not by the
        // cluster gap alone: a different cut and gap can produce the same
        // output and must not count as a second solution.
        let key = (join.cut, join.gap_clusters, data.sha256.clone());
        if attempt.oracle_hashes.insert(key)
            && attempt.oracle_results.len() < MAX_FRAG_ALTERNATIVES as usize
        {
            attempt.oracle_results.push((
                *join,
                JoinAlternative {
                    cut: join.cut,
                    tail_start: join.tail_start,
                    gap_clusters: join.gap_clusters,
                    sha256: data.sha256.clone(),
                    validity: data.validity,
                },
            ));
        }
    }
    if !state.seen_hashes.insert(data.sha256.clone()) {
        return Ok(());
    }
    data.checks = Some(attempt.checks);
    data.alternatives = Some(attempt.alternatives);
    if attempt.first_success.is_none() {
        attempt.first_success = Some(data);
    }
    Ok(())
}

fn attempt_head_joins(
    ctx: &FragmentJoinCtx<'_>,
    state: &mut FragmentScanState,
    warnings: &mut Vec<Warning>,
    internal_errors: &mut Vec<InternalError>,
) -> Result<Option<CarvedData>> {
    let FragmentJoinCtx {
        source,
        cand,
        fs,
        found,
        extents,
        opts,
        budget,
        stop,
        frag_deadline,
        gap_flags,
    } = *ctx;
    let Some(footer_hits) = found.get(&cand.kind) else {
        return Ok(None);
    };
    if !has_plausible_footer(cand, fs, footer_hits, opts) {
        return Ok(None);
    }
    let joins = candidate_joins(
        &CandidateJoinsCtx {
            source,
            cand,
            fs,
            extents,
            opts,
            budget: budget.as_ref(),
            stop,
            frag_deadline,
            gap_flags,
        },
        footer_hits,
    );
    // H-30: a PNG CRC hit is only an oracle, not proof. Keep every distinct
    // deep-validated `(cut, gap)` solution so two good-looking joins cannot be
    // collapsed into a silent first-success `verified` result.
    let oracle_joins = joins.iter().filter(|join| join.png_oracle).count();
    let mut attempt = JoinAttemptState::new(state.work_budget(opts));
    for join in joins {
        if attempt.limit_reached(ctx, state) {
            break;
        }
        run_join_attempt(ctx, state, warnings, internal_errors, &join, &mut attempt)?;
        if attempt.done() {
            break;
        }
    }
    if oracle_joins > 0 {
        return Ok(finish_oracle_join(
            attempt.oracle_results,
            attempt.first_success,
            attempt.alternatives,
            attempt.checks,
        ));
    }
    match attempt.first_success {
        Some(mut data) => {
            data.alternatives = Some(attempt.alternatives);
            Ok(Some(data))
        }
        None => Ok(None),
    }
}

/// Choose the single H-30 report row for one PNG head. A unique deep-validated
/// `(cut, gap)` result remains `verified`; two or more are downgraded to
/// `suspect` and keep equally ranked alternatives without guessing a winner.
fn finish_oracle_join(
    results: Vec<(FragmentJoin, JoinAlternative)>,
    first_success: Option<CarvedData>,
    alternatives: u64,
    checks: u64,
) -> Option<CarvedData> {
    let mut results = results;
    if results.is_empty() {
        return None;
    }
    let unique = results.len() == 1;
    let alternative_rows: Vec<JoinAlternative> =
        results.iter().map(|(_, row)| row.clone()).collect();
    // Ordered candidate generation is deterministic; do not guess a winner
    // among equally deep-validated geometries.
    results.sort_by_key(|(join, row)| {
        (
            join.cut,
            join.gap_clusters,
            join.tail_start,
            row.sha256.clone(),
        )
    });
    let (join, _) = results.remove(0);
    let mut data = first_success?;
    // H-30 never changes a result that was not deeply decoded. In particular,
    // a structure-mode legacy join must keep its old `verified` contract.
    if data.validation != Validation::Decoded || data.validity != Validity::Verified {
        return Some(data);
    }
    data.join = Some(JoinEvidence {
        method: "png_chunk_crc".to_string(),
        cut: join.cut,
        tail_start: join.tail_start,
        gap_clusters: join.gap_clusters,
        unique,
    });
    if !unique {
        let count = alternative_rows.len();
        data.join_alternatives = Some(alternative_rows);
        data.validity = Validity::Suspect;
        data.validation = Validation::Structure;
        data.validation_checks.push(ValidationCheck::new(
            "png_crc_join_ambiguous",
            Some(false),
            format!("{count} deep-validated PNG chunk-CRC joins"),
        ));
    }
    data.checks = Some(checks);
    data.alternatives = Some(alternatives);
    Some(data)
}

fn append_fragment_warnings(state: &FragmentScanState, warnings: &mut Vec<Warning>) {
    if let Some(&(offset, kind, examined, limit)) = state.work_limits.first() {
        warnings.push(Warning::new(
            "WORK_LIMIT",
            format!(
                "{} B-06 probe(s)/join(s) exceeded --max-work-per-candidate {} bytes; first at byte {} ({}) examined {} bytes",
                state.work_limits.len(),
                limit,
                offset,
                kind.label(),
                examined
            ),
        ));
    }
    if state.candidate_limit {
        warnings.push(Warning::new(
            "FRAGMENT_CANDIDATE_LIMIT",
            "B-06 stopped after reaching the authoritative --max-frag-candidates work-unit budget",
        ));
    }
    if state.time_limit {
        warnings.push(Warning::new(
            "FRAGMENT_TIME_LIMIT",
            "B-06 stopped after reaching the wall-clock --frag-time-limit safety net",
        ));
    }
}

fn finalize_fragment_files(mut kept: Vec<CarvedData>, state: FragmentScanState) -> FragmentResult {
    kept.retain(|f| {
        let replaced = state
            .successful_keys
            .contains(&(f.candidate.offset, f.candidate.kind));
        !replaced
    });
    kept.extend(state.successes);
    kept.sort_by_key(|f| (f.candidate.offset, f.candidate.kind as u8));
    FragmentResult {
        files: kept,
        nondeterministic_stop: state.time_limit,
    }
}

/// Shared inputs for the whole B-06 pass. The owned `kept` vector and mutable
/// diagnostics stay explicit so replacement and warning order are unchanged.
#[derive(Clone, Copy)]
struct FragmentRecoveryCtx<'a> {
    source: &'a dyn ImageSource,
    candidates: &'a [Candidate],
    extents: &'a [Extent],
    volumes: &'a [FsInfo],
    opts: &'a ScanOptions,
    budget: &'a Arc<MemoryBudget>,
    stop: &'a Stop,
}

fn recover_fragments(
    ctx: &FragmentRecoveryCtx<'_>,
    kept: Vec<CarvedData>,
    warnings: &mut Vec<Warning>,
    internal_errors: &mut Vec<InternalError>,
) -> Result<FragmentResult> {
    let FragmentRecoveryCtx {
        source,
        candidates,
        extents,
        volumes,
        opts,
        budget,
        stop,
    } = *ctx;
    let started = Instant::now();
    if volumes.is_empty() {
        warnings.push(Warning::new(
            "FRAGMENT_RECOVERY_SKIPPED",
            "B-06 needs a detected volume with cluster boundaries; no stitching attempted",
        ));
        return Ok(FragmentResult {
            files: kept,
            nondeterministic_stop: false,
        });
    }
    let classification = classify_fragment_heads(source, candidates, &kept, volumes, opts, stop);
    let mut state = FragmentScanState::new(started, &kept, opts, internal_errors);
    let probe_ctx = FragmentProbeCtx {
        source,
        candidates,
        volumes,
        opts,
        budget,
        stop,
        classification: &classification,
    };
    let heads = probe_fragment_heads(&probe_ctx, &mut state, warnings, internal_errors)?;
    let gap_flags = RefCell::new(GapFlagCache::default());
    let (found, footer_failed) =
        scan_fragment_footers(source, extents, &heads, opts, budget, &state, warnings);

    // Pass two: bounded join attempts for heads that actually failed deep
    // validation. The work-unit budget stays authoritative across both passes.
    if !footer_failed && !state.time_limit {
        for (cand, fs) in heads {
            if stop.check() {
                break;
            }
            if state.work_exhausted(state.work_budget(opts)) {
                break;
            }
            if state.time_exhausted(opts) {
                break;
            }
            let join_ctx = FragmentJoinCtx {
                source,
                cand,
                fs,
                found: &found,
                extents,
                opts,
                budget,
                stop,
                frag_deadline: state.deadline(opts),
                gap_flags: &gap_flags,
            };
            let joined = match attempt_head_joins(&join_ctx, &mut state, warnings, internal_errors)?
            {
                Some(data) => Some(data),
                None => {
                    png_chain::attempt_png_chain(&join_ctx, &mut state, warnings, internal_errors)?
                }
            };
            if let Some(data) = joined {
                state.successful_keys.insert((cand.offset, cand.kind));
                state.successes.push(data);
            }
        }
    }

    budget.release(gap_flags.borrow().bytes);
    append_fragment_warnings(&state, warnings);
    Ok(finalize_fragment_files(kept, state))
}

fn collect_outcomes(
    outcomes: Vec<CarveOutcome>,
    opts: &ScanOptions,
    stats: &mut ScanStats,
    warnings: &mut Vec<Warning>,
    internal_errors: &mut Vec<InternalError>,
) -> (Vec<CarvedData>, Vec<WorkLimit>, Vec<LowScored>) {
    let mut candidates: Vec<CarvedData> = Vec::new();
    let mut work_limited: Vec<WorkLimit> = Vec::new();
    let mut low_scored: Vec<LowScored> = Vec::new();
    for outcome in outcomes {
        match outcome {
            CarveOutcome::Carved(data) => candidates.push(*data),
            CarveOutcome::InternalError {
                offset,
                kind,
                message,
            } => internal_errors.push(InternalError {
                offset,
                file_type: kind,
                message,
            }),
            CarveOutcome::SkippedBudget {
                offset,
                kind,
                needed,
            } => {
                warnings.push(Warning::new(
                    "CANDIDATE_SKIPPED_BUDGET",
                    format!(
                        "candidate at byte {} ({}) needs {} which exceeds --max-memory",
                        offset,
                        kind.label(),
                        human_size(needed)
                    ),
                ));
            }
            CarveOutcome::WorkLimit {
                offset,
                kind,
                examined,
                limit,
            } => work_limited.push((offset, kind, examined, limit)),
            CarveOutcome::TimeLimit => {}
            CarveOutcome::Rejected(reason) => {
                stats.rejected += 1;
                if opts.verbose {
                    crate::ui::negative(format_args!("reject: {reason}"));
                }
            }
            CarveOutcome::TooSmall(size) => {
                stats.below_min_size += 1;
                if opts.verbose {
                    crate::ui::negative(format_args!("below --min-size {}: {size}", opts.min_size));
                }
            }
            CarveOutcome::LowScore {
                offset,
                kind,
                score,
            } => {
                stats.below_min_score += 1;
                low_scored.push((offset, kind, score));
                if opts.verbose {
                    crate::ui::negative(format_args!(
                        "below --min-score {}: {score} at byte {offset} ({})",
                        opts.min_score,
                        kind.label()
                    ));
                }
            }
            CarveOutcome::NotComplete => {
                stats.skipped_complete_only += 1;
                if opts.verbose {
                    crate::ui::negative(format_args!("truncated file skipped (--complete-only)"));
                }
            }
            CarveOutcome::TooLargeTruncated { offset, kind, size } => {
                stats.too_large_truncated += 1;
                warnings.push(Warning::for_candidate(
                    "TRUNCATED_TOO_LARGE",
                    format!(
                        "truncated {} at byte {offset} is {size} byte(s), exceeding --max-truncated-size {}",
                        kind.label(),
                        opts.max_truncated_size
                    ),
                    kind,
                    offset,
                    size,
                ));
                if opts.verbose {
                    crate::ui::negative(format_args!(
                        "truncated file {size} at byte {offset} exceeds --max-truncated-size {}",
                        opts.max_truncated_size
                    ));
                }
            }
        }
    }
    (candidates, work_limited, low_scored)
}

fn suppressed_flags(
    candidates: &[CarvedData],
    stats: &mut ScanStats,
    opts: &ScanOptions,
) -> Vec<bool> {
    let mut keep = vec![true; candidates.len()];
    let mut order: Vec<usize> = (0..candidates.len()).collect();
    order.sort_by_key(|&i| {
        candidates
            .get(i)
            .map_or((u64::MAX, std::cmp::Reverse(0)), |c| {
                (c.candidate.offset, std::cmp::Reverse(c.analysis.end))
            })
    });
    let mut stack: Vec<usize> = Vec::new();
    for i in order {
        let Some(child) = candidates.get(i) else {
            continue;
        };
        let child_start = child.candidate.offset;
        let child_end = child_start.saturating_add(child.analysis.end as u64);
        while let Some(&top) = stack.last() {
            let parent_end = candidates.get(top).map_or(0, |candidate| {
                candidate
                    .candidate
                    .offset
                    .saturating_add(candidate.analysis.end as u64)
            });
            if parent_end <= child_start {
                stack.pop();
            } else {
                break;
            }
        }
        let parent = stack.iter().rev().copied().find(|&j| {
            let Some(p) = candidates.get(j) else {
                return false;
            };
            let p_start = p.candidate.offset;
            let p_end = p_start.saturating_add(p.analysis.end as u64);
            p.analysis.complete
                && p.analysis.end > child.analysis.end
                && p_start <= child_start
                && p_end >= child_end
        });
        if let Some(j) = parent {
            if let Some(slot) = keep.get_mut(i) {
                *slot = false;
            }
            stats.suppressed_nested += 1;
            if opts.verbose {
                if let Some(parent) = candidates.get(j) {
                    crate::ui::negative(format_args!(
                        "nested object {} at offset {} suppressed inside {} at offset {}",
                        child.candidate.kind.label(),
                        child_start,
                        parent.candidate.kind.label(),
                        parent.candidate.offset
                    ));
                }
            }
            continue;
        }
        stack.push(i);
    }
    keep
}

fn dedupe_candidates(
    candidates: Vec<CarvedData>,
    stats: &mut ScanStats,
    opts: &ScanOptions,
) -> Vec<CarvedData> {
    let mut seen: HashMap<String, u64> = HashMap::new();
    let mut kept = Vec::with_capacity(candidates.len());
    for data in candidates {
        if let Some(prev) = seen.get(&data.sha256) {
            stats.duplicate_hashes += 1;
            if opts.verbose {
                crate::ui::negative(format_args!(
                    "duplicate hash of #{prev:05} at offset {}",
                    data.candidate.offset
                ));
            }
        } else {
            let seq = kept.len() as u64 + 1;
            seen.insert(data.sha256.clone(), seq);
            kept.push(data);
        }
    }
    kept
}

fn work_limit_warning(first: &WorkLimit, count: usize) -> Warning {
    let (offset, kind, examined, limit) = *first;
    Warning::new(
        "WORK_LIMIT",
        format!(
            "{} candidate(s) exceeded --max-work-per-candidate {} bytes;                  first at byte {} ({}) examined {} bytes",
            count,
            limit,
            offset,
            kind.label(),
            examined
        ),
    )
}

/// H-02: a low score must never silently discard evidence. This warning is
/// deliberately not in `Warning::incomplete()`: the run still finished, and
/// the default `--min-score` semantics stay unchanged (§9 Q3).
fn low_score_warning(low: &[LowScored], min_score: u8) -> Warning {
    let offsets: Vec<String> = low
        .iter()
        .take(3)
        .map(|(offset, kind, score)| format!("{offset} ({} score {score})", kind.label()))
        .collect();
    Warning::new(
        "BELOW_MIN_SCORE",
        format!(
            "{} candidate(s) scored below --min-score {min_score} and were not written; first offsets: {}",
            low.len(),
            offsets.join(", ")
        ),
    )
}

fn postfilter(
    outcomes: Vec<CarveOutcome>,
    opts: &ScanOptions,
    stats: &mut ScanStats,
    warnings: &mut Vec<Warning>,
    internal_errors: &mut Vec<InternalError>,
) -> Vec<CarvedData> {
    let (mut candidates, work_limited, mut low_scored) =
        collect_outcomes(outcomes, opts, stats, warnings, internal_errors);
    if opts.suppress_nested && candidates.len() > 1 {
        let keep = suppressed_flags(&candidates, stats, opts);
        let mut idx = 0usize;
        candidates.retain(|_c| {
            let keep_this = keep.get(idx).copied().unwrap_or(false);
            idx += 1;
            keep_this
        });
    }
    if opts.dedupe_hashes {
        candidates = dedupe_candidates(candidates, stats, opts);
    }
    if opts.verified_only {
        let before = candidates.len();
        candidates.retain(|data| data.validity == Validity::Verified);
        stats.skipped_verified_only += before - candidates.len();
        if opts.verbose && before > candidates.len() {
            crate::ui::negative(format_args!(
                "{} candidate(s) skipped (--verified-only)",
                before - candidates.len()
            ));
        }
    }
    if let Some(first) = work_limited.first() {
        warnings.push(work_limit_warning(first, work_limited.len()));
    }
    if !low_scored.is_empty() {
        low_scored.sort_by_key(|(offset, kind, _)| (*offset, *kind as u8));
        warnings.push(low_score_warning(&low_scored, opts.min_score));
    }
    candidates
}

/// Stream one source range into a file and a live SHA-256 context.
fn stream_range(
    source: &dyn ImageSource,
    writer: &mut dyn Write,
    hasher: &mut sha2::Sha256,
    offset: u64,
    len: u64,
    scratch: &mut [u8],
) -> Result<()> {
    let mut remaining = len;
    let mut at = offset;
    while remaining > 0 {
        let chunk = usize::try_from(remaining.min(scratch.len() as u64)).unwrap_or(scratch.len());
        if chunk == 0 {
            bail!("write buffer is empty");
        }
        let Some(scratch_chunk) = scratch.get_mut(..chunk) else {
            bail!("write buffer is smaller than the requested chunk");
        };
        read_exact_at(source, scratch_chunk, at)
            .with_context(|| format!("cannot re-read carved bytes at offset {at}"))?;
        let written: &[u8] = scratch_chunk;
        writer
            .write_all(written)
            .with_context(|| "cannot stream carved bytes to a temporary file")?;
        hasher.update(written);
        at = at.saturating_add(chunk as u64);
        remaining -= chunk as u64;
    }
    Ok(())
}

struct OutputPaths {
    seq: u64,
    rel_path: String,
    path: PathBuf,
    tmp: PathBuf,
}

fn output_paths(
    idx: usize,
    data: &CarvedData,
    volumes: &[FsInfo],
    multi: bool,
    out_dir: &Path,
) -> OutputPaths {
    let seq = idx as u64 + 1;
    let filename = format!(
        "{:05}_{}_{:016x}.{}",
        seq,
        data.candidate.kind.ext(),
        data.candidate.offset,
        data.candidate.kind.ext()
    );
    let rel_path = if multi {
        let part = volumes
            .iter()
            .position(|v| {
                data.candidate.offset >= v.offset
                    && data.candidate.offset < v.offset.saturating_add(v.length)
            })
            .map_or(1, |i| {
                volumes
                    .get(i)
                    .and_then(|volume| volume.partition_index)
                    .unwrap_or(i + 1)
            });
        format!("part{part}/{filename}")
    } else {
        filename.clone()
    };
    let path = out_dir.join(&rel_path);
    // H-58: the temporary name is created by `create_private_temp` after the
    // parent exists; nothing predictable is reserved here.
    OutputPaths {
        seq,
        rel_path,
        path,
        tmp: PathBuf::new(),
    }
}

fn stream_file_digest(
    source: &dyn ImageSource,
    mut file: File,
    data: &CarvedData,
    scratch: &mut [u8],
    fail_after: Option<u64>,
) -> Result<(String, File)> {
    let mut hasher = sha2::Sha256::new();
    // D-144: the failing writer exists only with `test-hooks`; without it
    // `fail_after` is always `None`.
    #[cfg(feature = "test-hooks")]
    if let Some(limit) = fail_after {
        let mut writer = FailingWriter {
            inner: &mut file,
            remaining: limit,
        };
        stream_payload(source, &mut writer, &mut hasher, data, scratch)?;
        return Ok((hex(&hasher.finalize()), file));
    }
    #[cfg(not(feature = "test-hooks"))]
    let _: Option<u64> = fail_after;
    stream_payload(source, &mut file, &mut hasher, data, scratch)?;
    Ok((hex(&hasher.finalize()), file))
}

/// H-57: the payload writer shared by the normal path and the deterministic
/// write-failure test seam.
fn stream_payload(
    source: &dyn ImageSource,
    file: &mut dyn Write,
    hasher: &mut sha2::Sha256,
    data: &CarvedData,
    scratch: &mut [u8],
) -> Result<()> {
    if let Some(bytes) = data.repair_replacement.as_deref() {
        file.write_all(bytes)
            .with_context(|| "cannot write cropped repair output")?;
        hasher.update(bytes);
    } else {
        match &data.payload {
            PayloadSpec::Range { offset, len } => {
                stream_range(source, file, hasher, *offset, *len, scratch)?;
            }
            PayloadSpec::Join { fragments } => {
                for fragment in fragments {
                    stream_range(source, file, hasher, fragment.offset, fragment.len, scratch)?;
                }
            }
        }
    }
    if !data.repair_suffix.is_empty() {
        file.write_all(&data.repair_suffix)
            .with_context(|| "cannot append repair suffix")?;
        hasher.update(&data.repair_suffix);
    }
    Ok(())
}

/// H-57: deterministic write-failure injection for the CLI test. It is inert
/// unless both variables are set and the target matches the output path, and
/// it exists only in builds with the `test-hooks` feature (D-143, LZ-11).
#[cfg(not(feature = "test-hooks"))]
#[inline(always)]
fn injected_write_limit(_rel_path: &str) -> Option<u64> {
    None
}

#[cfg(feature = "test-hooks")]
fn injected_write_limit(rel_path: &str) -> Option<u64> {
    let target = std::env::var("LAZARE_TEST_WRITE_FAIL_FILE").ok()?;
    let after = std::env::var("LAZARE_TEST_WRITE_FAIL_AFTER")
        .ok()?
        .parse()
        .ok()?;
    let name = Path::new(rel_path)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(rel_path);
    (target == rel_path || target == name).then_some(after)
}

#[cfg(feature = "test-hooks")]
struct FailingWriter<'a> {
    inner: &'a mut dyn Write,
    remaining: u64,
}

#[cfg(feature = "test-hooks")]
impl Write for FailingWriter<'_> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if self.remaining == 0 {
            return Err(std::io::Error::other("injected write failure"));
        }
        let allowed = usize::try_from(self.remaining.min(buf.len() as u64)).unwrap_or(buf.len());
        let Some(head) = buf.get(..allowed) else {
            return Err(std::io::Error::other(
                "write buffer is smaller than requested",
            ));
        };
        let written = self.inner.write(head)?;
        self.remaining = self.remaining.saturating_sub(written as u64);
        Ok(written)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }
}

/// H-38/H-45: a cleanup failure must be visible and counted, not discarded.
fn discard_output_tmp(path: &Path, warnings: &mut Vec<Warning>, stats: &mut ScanStats) {
    match fs::remove_file(path) {
        Ok(()) => {}
        Err(e) if e.kind() == ErrorKind::NotFound => {}
        Err(e) => {
            stats.cleanup_failed = stats.cleanup_failed.saturating_add(1);
            warnings.push(Warning::new(
                "OUTPUT_CLEANUP_FAILED",
                format!("cannot remove temporary file '{}': {e}", path.display()),
            ));
        }
    }
}

fn source_changed_warning(data: &CarvedData, rel_path: &str, digest: &str) -> Warning {
    Warning::new(
        "SOURCE_CHANGED",
        format!(
            "source bytes at offset {} changed before writing {}; expected {}, wrote {}",
            data.candidate.offset, rel_path, data.sha256, digest
        ),
    )
}

fn validity_reason_code(data: &CarvedData) -> String {
    if data.join.as_ref().is_some_and(|join| !join.unique) {
        return "ambiguous_png_crc_join".into();
    }
    match data.validity {
        Validity::Verified => {
            if data.candidate.kind == FileType::Pdf {
                // H-40/Q16: PDF `verified` means the object graph, xref and
                // page tree verified; the content stream was not rendered.
                "decoded_object_graph".into()
            } else {
                "validator_passed".into()
            }
        }
        Validity::Structural => {
            if data.validation == Validation::Decoded {
                "decoded_without_full_proof".into()
            } else {
                "structure_only".into()
            }
        }
        Validity::Suspect => data
            .validation_checks
            .iter()
            .find(|check| check.ok == Some(false))
            .map_or_else(
                || "integrity_check_failed".into(),
                |check| format!("failed_check:{}", check.name),
            ),
        Validity::Partial => "truncated_prefix".into(),
        Validity::Repaired => "repair_revalidated".into(),
    }
}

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

fn validity_reason_code_raw(
    validation: Validation,
    status: Status,
    validity: Validity,
    checks: &[ValidationCheck],
) -> String {
    if status == Status::Truncated {
        return "truncated_prefix".to_string();
    }
    if validity == Validity::Suspect {
        return checks
            .iter()
            .find(|check| check.ok == Some(false))
            .map_or_else(
                || "integrity_check_failed".to_string(),
                |check| format!("failed_check:{}", check.name),
            );
    }
    match validation {
        Validation::Decoded => "decoded".to_string(),
        Validation::Structure => "structural".to_string(),
        Validation::Partial => "partial_validation".to_string(),
        Validation::Unverified => "unverified".to_string(),
    }
}

fn build_carved_file(
    seq: u64,
    data: &CarvedData,
    rel_path: String,
    volumes: &[FsInfo],
    mode: ScanMode,
    opts: &ScanOptions,
) -> CarvedFile {
    let mut notes = data.analysis.notes.clone();
    notes.extend(data.validation_notes.iter().cloned());
    let (lba, cluster, allocated, partition_index) =
        allocation_metadata(data.candidate.offset, volumes, mode);
    CarvedFile {
        seq,
        file_type: data.candidate.kind,
        offset: data.candidate.offset,
        size: data.output_len,
        carved_size: data.analysis.end as u64,
        sha256: data.sha256.clone(),
        status: data.analysis.status(data.repaired),
        score: data.analysis.score,
        width: data.analysis.width,
        height: data.analysis.height,
        repaired: data.repaired,
        path: rel_path,
        notes,
        validation: data.validation,
        validity: data.validity,
        validity_reason: validity_reason_code(data),
        tail_trimmed_bytes: data.tail_trimmed_bytes,
        aligned: aligned(data.candidate.offset, opts.align, volumes),
        nested_in: None,
        sha256_output: data.repaired.then(|| data.sha256.clone()),
        repair_validated: data.repaired,
        recovered_rows: data.recovered_rows,
        total_rows: data.total_rows,
        recovered_fraction: data
            .recovered_rows
            .zip(data.total_rows)
            .map(|(kept, total)| {
                if total == 0 {
                    0.0
                } else {
                    f64::from(kept) / f64::from(total)
                }
            }),
        validated_bytes: data.validated_bytes,
        lba,
        cluster,
        partition_index,
        extent_id: data.candidate.extent_id,
        allocated,
        source: if data.fragments.len() > 1 {
            "bgc".into()
        } else {
            "carve".into()
        },
        fragments: data.fragments.clone(),
        validation_checks: data.validation_checks.clone(),
        checks: data.checks,
        confidence: data.confidence,
        alternatives: data.alternatives,
        join: data.join.clone(),
        join_alternatives: data.join_alternatives.clone(),
        sha256_original: data.sha256_original.clone(),
        original_name: None,
        mtime: None,
        contiguous_assumed: None,
        overwritten_clusters: None,
        metadata_notes: None,
        sparse_bytes: None,
    }
}

fn output_limit_warning(skipped_output: usize, written: u64, output_limit: u64) -> Warning {
    Warning::new(
        "OUTPUT_LIMIT",
        format!(
            "--max-output {} reached after {} byte(s); {skipped_output} candidate(s) were not written",
            human_size(output_limit),
            written
        ),
    )
}

/// Shared inputs for output writing. The tuple form keeps the call site short
/// while the mutable stats object stays explicit; byte and rejection counts are
/// updated at the same points as before.
#[derive(Clone, Copy)]
struct WriteCtx<'a>(
    &'a dyn ImageSource,
    &'a Path,
    &'a [CarvedData],
    &'a [FsInfo],
    ScanMode,
    &'a ScanOptions,
    &'a MemoryBudget,
    &'a Stop,
    &'a rayon::ThreadPool,
);

/// H-51: the data fsyncs of a batch are serialised by the file system's
/// journal. Measured on ext4, 64 staged files per batch keeps the durable
/// default near `--sync none` (about 1.1x; 256 measured about 1.3x) while
/// still amortising the directory flush over a batch.
const SYNC_BATCH: usize = 64;

struct PendingOutput {
    paths: OutputPaths,
    record: CarvedFile,
    output_len: u64,
    file: Option<File>,
}

/// H-38/Q22: close and, for the durable modes, flush every staged temporary
/// file before any rename. `each` keeps the historical serial per-file flush;
/// Linux `batch` issues one `syncfs` for the whole batch, which is safe for
/// evidence because the order data -> rename -> directory flush is unchanged.
fn flush_pending_files(
    pending: &mut [PendingOutput],
    sync: SyncMode,
    pool: &rayon::ThreadPool,
    out_dir: &Path,
) -> Result<()> {
    #[cfg(not(target_os = "linux"))]
    let _ = out_dir;
    match sync {
        SyncMode::Batch => {
            #[cfg(target_os = "linux")]
            {
                let _ = pool;
                let dir = File::open(out_dir).with_context(|| {
                    format!("cannot open output directory '{}'", out_dir.display())
                })?;
                rustix::fs::syncfs(&dir).with_context(|| {
                    format!(
                        "cannot flush the output file system at '{}'",
                        out_dir.display()
                    )
                })?;
            }
            #[cfg(not(target_os = "linux"))]
            {
                pool.install(|| {
                    pending.par_iter().try_for_each(|item| -> Result<()> {
                        if let Some(file) = item.file.as_ref() {
                            file.sync_all().with_context(|| {
                                format!(
                                    "cannot flush temporary file '{}'",
                                    item.paths.tmp.display()
                                )
                            })?;
                        }
                        Ok(())
                    })
                })?;
            }
        }
        SyncMode::Each => {
            for item in pending.iter() {
                if let Some(file) = item.file.as_ref() {
                    file.sync_all().with_context(|| {
                        format!("cannot flush temporary file '{}'", item.paths.tmp.display())
                    })?;
                }
            }
        }
        SyncMode::None => {}
    }
    // POSIX can rename an open file, but Windows cannot; close every handle
    // before the publish loop.
    for item in pending.iter_mut() {
        item.file = None;
    }
    Ok(())
}

/// H-38/H-56: publish a batch of finished temporary files under one durability
/// policy. `each` (batch size 1) keeps the historical flush-then-rename order;
/// `batch` flushes every temporary (one `syncfs` on Linux) before any rename,
/// then flushes the touched directories once; `none` skips both explicit
/// flushes.
fn flush_output_batch(
    ctx: WriteCtx<'_>,
    pending: &mut Vec<PendingOutput>,
    records: &mut Vec<CarvedFile>,
    written: &mut u64,
    stats: &mut ScanStats,
    warnings: &mut Vec<Warning>,
) -> Result<()> {
    // The durability policy, the pool and the output directory come from the
    // write context (H-22, D-124); the four sinks stay explicit.
    let WriteCtx(_, out_dir, _, _, _, opts, _, _, pool) = ctx;
    let sync = opts.sync;
    if pending.is_empty() {
        return Ok(());
    }
    // H-56: batch durability is paid once for the whole batch. The directory
    // that holds the temporary files is the `syncfs` target; sub-directories
    // live on the same file system, so one handle covers them.
    let sync_dir = out_dir;
    if let Err(e) = flush_pending_files(pending, sync, pool, sync_dir) {
        for item in pending.drain(..) {
            discard_output_tmp(&item.paths.tmp, warnings, stats);
        }
        return Err(e);
    }
    let mut dirs: HashSet<PathBuf> = HashSet::new();
    let mut failure: Option<anyhow::Error> = None;
    let mut published: Vec<PendingOutput> = Vec::with_capacity(pending.len());
    let mut items = std::mem::take(pending).into_iter();
    while let Some(item) = items.next() {
        match publish_file(&item.paths.tmp, &item.paths.path) {
            Ok(()) => {
                if sync == SyncMode::Batch {
                    if let Some(parent) = item.paths.path.parent() {
                        dirs.insert(parent.to_path_buf());
                    }
                }
                published.push(item);
            }
            Err(e) => {
                discard_output_tmp(&item.paths.tmp, warnings, stats);
                failure = Some(e);
                // H-57: never delete an already renamed output, but remove
                // every temporary of the rest of this batch.
                for rest in items {
                    discard_output_tmp(&rest.paths.tmp, warnings, stats);
                }
                break;
            }
        }
    }
    if failure.is_none() && sync == SyncMode::Batch {
        for dir in &dirs {
            if let Err(e) = sync_directory(dir) {
                failure = Some(e);
                break;
            }
        }
    }
    // H-57: the report is the index of the evidence, so every successful
    // rename is recorded even when a later rename or directory flush fails.
    for item in published {
        *written = written.saturating_add(item.output_len);
        stats.bytes_written = stats.bytes_written.saturating_add(item.output_len);
        crate::ui::finding(&ui_finding(&item.record));
        records.push(item.record);
    }
    match failure {
        Some(e) => Err(e),
        None => Ok(()),
    }
}

/// H-38: create the output parent once per run; later files reuse the cache.
fn ensure_output_parent(paths: &OutputPaths, created_dirs: &mut HashSet<PathBuf>) -> Result<()> {
    let Some(parent) = paths.path.parent() else {
        return Ok(());
    };
    if created_dirs.contains(parent) {
        return Ok(());
    }
    crate::util::create_output_dir_all(parent)
        .with_context(|| format!("cannot create output directory '{}'", parent.display()))?;
    created_dirs.insert(parent.to_path_buf());
    Ok(())
}

/// H-38: write, verify and stage one carved output. `None` means the source
/// changed under the scan and the temporary file was discarded; the caller
/// keeps going (historical behaviour).
fn stage_output(
    ctx: WriteCtx<'_>,
    data: &CarvedData,
    paths: OutputPaths,
    scratch: &mut [u8],
    created_dirs: &mut HashSet<PathBuf>,
    warnings: &mut Vec<Warning>,
    stats: &mut ScanStats,
) -> Result<Option<PendingOutput>> {
    let WriteCtx(source, _out_dir, _files, volumes, mode, opts, _budget, _stop, _pool) = ctx;
    ensure_output_parent(&paths, created_dirs)?;
    let (tmp, file) = create_private_temp(&paths.path)?;
    let mut paths = paths;
    paths.tmp = tmp;
    let fail_after = injected_write_limit(&paths.rel_path);
    let (digest, file) = match stream_file_digest(source, file, data, scratch, fail_after) {
        Ok(result) => result,
        Err(e) => {
            discard_output_tmp(&paths.tmp, warnings, stats);
            return Err(e);
        }
    };
    if digest != data.sha256 {
        drop(file);
        discard_output_tmp(&paths.tmp, warnings, stats);
        stats.rejected = stats.rejected.saturating_add(1);
        warnings.push(source_changed_warning(data, &paths.rel_path, &digest));
        return Ok(None);
    }
    let record = build_carved_file(paths.seq, data, paths.rel_path.clone(), volumes, mode, opts);
    Ok(Some(PendingOutput {
        paths,
        record,
        output_len: data.output_len,
        file: Some(file),
    }))
}

/// H-57: the write stage returns the files it managed to publish together
/// with the first failure, so the caller can still build a report and manifest.
struct WriteOutcome {
    files: Vec<CarvedFile>,
    warnings: Vec<Warning>,
    error: Option<anyhow::Error>,
}

fn write_outputs(ctx: WriteCtx<'_>, stats: &mut ScanStats) -> Result<WriteOutcome> {
    let WriteCtx(_, out_dir, files, volumes, _, opts, budget, stop, _) = ctx;
    // With more than one scanned volume each file goes into its own
    // `part<N>/` sub-directory so outputs of different partitions cannot be
    // confused (A-07 `--partition all`).
    let multi = volumes.len() > 1;
    let write_buf_len = 64 * 1024u64;
    let _write_guard = BudgetGuard::reserve(budget, write_buf_len, "allocating the write buffer")?;
    let mut scratch = vec![0u8; write_buf_len as usize];
    let mut records = Vec::with_capacity(files.len());
    let mut warnings = Vec::new();
    if !files.is_empty() {
        crate::ui::info(format_args!("writing {} file(s)", files.len()));
    }
    let write_status = crate::ui::status(crate::ui::PhaseSpec {
        label: "Writing",
        unit: crate::ui::Unit::Items,
        total: files.len() as u64,
        hits_label: None,
    });
    let output_limit = effective_max_output(opts);
    let mut written = 0u64;
    // Batch mode publishes `written` only when a batch flushes; `accepted`
    // tracks the bytes already staged so `--max-output` selects the same files
    // as the historical per-file path.
    let mut accepted = 0u64;
    let mut skipped_output = 0usize;
    let batch_size = if opts.sync == SyncMode::Batch {
        SYNC_BATCH
    } else {
        1
    };
    let mut pending: Vec<PendingOutput> = Vec::new();
    let mut created_dirs: HashSet<PathBuf> = HashSet::new();
    let mut failure: Option<anyhow::Error> = None;
    macro_rules! flush_pending {
        () => {
            flush_output_batch(
                ctx,
                &mut pending,
                &mut records,
                &mut written,
                stats,
                &mut warnings,
            )
        };
    }

    for (idx, data) in files.iter().enumerate() {
        write_status.update_status(idx as u64, 0);
        if stop.check() {
            // H-28: the current output, if any, is always finished and
            // atomically renamed before the next iteration checks the flag.
            // No partially written file is left behind.
            if let Err(e) = flush_pending!() {
                failure = Some(e);
            }
            break;
        }
        if accepted.saturating_add(data.output_len) > output_limit {
            skipped_output = files.len().saturating_sub(idx);
            if let Err(e) = flush_pending!() {
                failure = Some(e);
            }
            break;
        }
        let paths = output_paths(idx, data, volumes, multi, out_dir);
        let staged = stage_output(
            ctx,
            data,
            paths,
            &mut scratch,
            &mut created_dirs,
            &mut warnings,
            stats,
        );
        let staged = match staged {
            Ok(staged) => staged,
            Err(e) => {
                // H-57: publish the finished files of this batch, then keep
                // the failure for the report instead of returning early.
                match flush_pending!() {
                    Err(flush_error) => failure = Some(flush_error),
                    Ok(()) => failure = Some(e),
                }
                break;
            }
        };
        let Some(item) = staged else {
            continue;
        };
        accepted = accepted.saturating_add(item.output_len);
        pending.push(item);
        if pending.len() >= batch_size {
            if let Err(e) = flush_pending!() {
                failure = Some(e);
                break;
            }
        }
    }
    if failure.is_none() {
        if let Err(e) = flush_pending!() {
            failure = Some(e);
        }
    }
    if skipped_output > 0 {
        warnings.push(output_limit_warning(skipped_output, written, output_limit));
    }
    if opts.verbose {
        let cleanup_failed = warnings
            .iter()
            .filter(|warning| warning.code == "OUTPUT_CLEANUP_FAILED")
            .count();
        if cleanup_failed > 0 {
            crate::ui::negative(format_args!(
                "{cleanup_failed} temporary output file(s) could not be removed"
            ));
        }
    }
    Ok(WriteOutcome {
        files: records,
        warnings,
        error: failure,
    })
}

/// H-38: write the carved files, fold their warnings into the scan, refresh the
/// output stats and write the optional manifest. Keeping this out of `run_scan`
/// preserves the function-length lint without changing warning order.
fn publish_scan_outputs(
    ctx: WriteCtx<'_>,
    stats: &mut ScanStats,
    warnings: &mut Vec<Warning>,
) -> Result<Vec<CarvedFile>> {
    let outcome = write_outputs(ctx, stats)?;
    warnings.extend(outcome.warnings);
    update_output_stats(stats, &outcome.files);
    let WriteCtx(_, out_dir, _, _, _, opts, _, _, _) = ctx;
    if let Some(error) = outcome.error {
        // H-57: exit 3 with the partial index rather than losing the report.
        warnings.push(Warning::new("OUTPUT_WRITE_FAILED", format!("{error:#}")));
    }
    if opts.manifest {
        // H-57: the manifest indexes the files that exist; a full disk may
        // prevent it even when the report itself can still be written.
        if let Err(error) = write_manifest_with_sync(out_dir, &outcome.files, opts.sync) {
            warnings.push(Warning::new(
                "OUTPUT_WRITE_FAILED",
                format!("cannot write SHA256SUMS: {error:#}"),
            ));
        }
    }
    Ok(outcome.files)
}

fn allocation_metadata(
    offset: u64,
    volumes: &[FsInfo],
    mode: ScanMode,
) -> (u64, Option<u64>, Option<bool>, Option<usize>) {
    match volume_at(volumes, offset) {
        Some(fs) => {
            let lba = offset / fs.bytes_per_sector.max(1) as u64;
            let cluster = offset.checked_sub(fs.data_start).and_then(|rel| {
                if fs.cluster_size == 0 || rel % fs.cluster_size != 0 {
                    return None;
                }
                let index = rel / fs.cluster_size;
                Some(match fs.kind {
                    crate::fs::FsKind::Ntfs => index,
                    _ => index.saturating_add(2),
                })
            });
            let allocated = match mode {
                ScanMode::Unallocated => Some(false),
                ScanMode::Allocated => Some(true),
                _ => None,
            };
            (lba, cluster, allocated, fs.partition_index)
        }
        None => (offset / 512, None, None, None),
    }
}

fn write_file_atomic(path: &Path, data: &[u8], sync: SyncMode) -> Result<()> {
    let (tmp, mut file) = create_private_temp(path)?;
    let written = (|| -> Result<()> {
        file.write_all(data)
            .with_context(|| format!("cannot write temporary file '{}'", tmp.display()))?;
        if sync != SyncMode::None {
            file.sync_all()
                .with_context(|| format!("cannot flush temporary file '{}'", tmp.display()))?;
        }
        Ok(())
    })();
    drop(file);
    if let Err(error) = written {
        let _ = fs::remove_file(&tmp);
        return Err(error);
    }
    if let Err(error) = publish_file(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(error);
    }
    if sync == SyncMode::Batch {
        if let Some(parent) = path.parent() {
            sync_directory(parent)?;
        }
    }
    Ok(())
}

/// Rewrite the manifest after an additive metadata pass so metadata-only rows
/// are included. Normal scans still write it from `run_scan` only.
pub fn write_manifest(out_dir: &Path, files: &[CarvedFile]) -> Result<()> {
    write_manifest_with_sync(out_dir, files, SyncMode::Each)
}

/// H-38: write the manifest under an explicit durability policy.
pub fn write_manifest_with_sync(
    out_dir: &Path,
    files: &[CarvedFile],
    sync: SyncMode,
) -> Result<()> {
    let path = out_dir.join("SHA256SUMS");
    let mut text = String::new();
    for f in files {
        // Comment lines are ignored by sha256sum, so the historical manifest
        // format remains verifiable while carrying the authoritative label.
        text.push_str(&format!(
            "# {} validity={}\n",
            f.path,
            f.validity.display_label()
        ));
        text.push_str(&format!("{}  {}\n", f.sha256, f.path));
    }
    write_file_atomic(&path, text.as_bytes(), sync)
}

/// H-58/Q23: an output directory another user can create entries in is
/// reported, not refused; the temporary-name fix still prevents a plant from
/// being followed.
///
/// Any group or world write bit counts (D-107 clause 5). A directory the run
/// creates itself is made `0o755` whatever the umask (D-121), so under the
/// user-private-group `umask 002` of Debian, Ubuntu, Kali and Fedora a default
/// run does not trip this on its own directory; only a directory the caller
/// chose that is writable by others does.
#[cfg(unix)]
fn insecure_output_dir_warning(out_dir: &Path) -> Option<Warning> {
    use std::os::unix::fs::PermissionsExt;
    let metadata = fs::metadata(out_dir).ok()?;
    if !metadata.is_dir() {
        return None;
    }
    let mode = metadata.permissions().mode();
    if mode & 0o022 == 0 {
        return None;
    }
    Some(Warning::new(
        "OUTPUT_DIR_INSECURE",
        format!(
            "output directory '{}' is group/world-writable (mode {:04o}); \
             another user can create entries there",
            out_dir.display(),
            mode & 0o7777
        ),
    ))
}

#[cfg(not(unix))]
fn insecure_output_dir_warning(_out_dir: &Path) -> Option<Warning> {
    None
}

fn prepare_output_dir(out_dir: &Path, force: bool) -> Result<()> {
    if out_dir.exists() {
        if !out_dir.is_dir() {
            bail!(
                "output path '{}' exists and is not a directory",
                out_dir.display()
            );
        }
        let non_empty = fs::read_dir(out_dir)
            .with_context(|| format!("cannot list '{}'", out_dir.display()))?
            .next()
            .is_some();
        if non_empty && !force {
            bail!(
                "output directory '{}' is not empty (use --force to write anyway)",
                out_dir.display()
            );
        }
    } else {
        crate::util::create_output_dir_all(out_dir)
            .with_context(|| format!("cannot create '{}'", out_dir.display()))?;
    }
    Ok(())
}

/// One row of the results table: the files of `kind` by validity class.
fn type_row(report: &ScanReport, kind: FileType) -> Option<crate::ui::TypeRow> {
    let files: Vec<&CarvedFile> = report
        .files
        .iter()
        .filter(|f| f.file_type == kind)
        .collect();
    if files.is_empty() {
        return None;
    }
    let count = |validity| files.iter().filter(|f| f.validity == validity).count();
    Some(crate::ui::TypeRow {
        kind: kind.label().to_string(),
        files: files.len(),
        verified: count(Validity::Verified),
        structural: count(Validity::Structural),
        suspect: count(Validity::Suspect),
        partial: count(Validity::Partial),
        repaired: count(Validity::Repaired),
        bytes: files.iter().map(|f| f.size).sum(),
    })
}

/// Show the results table (one row per file type) and its legend on stderr.
/// Prints nothing until the UI is initialised (the CLI does that).
pub fn print_results(report: &ScanReport) {
    if report.files.is_empty() {
        crate::ui::info(format_args!("No files were carved."));
        return;
    }
    let rows: Vec<crate::ui::TypeRow> = FileType::all()
        .into_iter()
        .filter_map(|kind| type_row(report, kind))
        .collect();
    crate::ui::results_table(rows);
}

/// The rows of the closing block: elapsed time, bytes scanned, files
/// recovered, output path (and the candidate accounting).
fn footer_rows(report: &ScanReport) -> Vec<crate::ui::Row> {
    use crate::ui::{Row, Tone};
    let stats = &report.stats;
    let (status, tone) = if report.interrupted {
        ("interrupted (Ctrl+C): the report is partial", Tone::Warn)
    } else if report.warnings.iter().any(Warning::incomplete) {
        (
            "incomplete: evidence may be missing (see the warnings)",
            Tone::Warn,
        )
    } else {
        ("finished", Tone::Good)
    };
    let mut rows = vec![
        Row::new("Status", status).toned(tone),
        Row::new(
            "Elapsed",
            crate::util::human_duration(u128::from(report.duration_ms)),
        ),
        Row::new(
            "Scanned",
            format!(
                "{} in {} extent(s) [{}] at {:.1} MiB/s",
                human_size(report.bytes_scanned),
                stats.extents,
                report.mode,
                report.throughput_mib_s
            ),
        ),
        Row::new(
            "Candidates",
            format!(
                "{} examined | {} carved | {} rejected",
                stats.candidates, stats.carved, stats.rejected
            ),
        ),
    ];
    // Only the filters that removed something; zeros are noise.
    let filtered: Vec<String> = [
        ("min-size", stats.below_min_size),
        ("min-score", stats.below_min_score),
        ("complete-only", stats.skipped_complete_only),
        ("verified-only", stats.skipped_verified_only),
        ("too-large-truncated", stats.too_large_truncated),
        ("duplicate-hash", stats.duplicate_hashes),
        ("nested", stats.suppressed_nested),
    ]
    .iter()
    .filter(|(_, count)| *count > 0)
    .map(|(name, count)| format!("{name}={count}"))
    .collect();
    if !filtered.is_empty() {
        rows.push(Row::new("Filtered", filtered.join(" ")));
    }
    let bytes: u64 = report.files.iter().map(|f| f.size).sum();
    let recovered = Row::new(
        "Recovered",
        format!("{} file(s), {}", report.files.len(), human_size(bytes)),
    );
    rows.push(if report.files.is_empty() {
        recovered
    } else {
        recovered.toned(Tone::Good)
    });
    rows.push(Row::new("Output", report.output_dir.clone()));
    rows
}

/// Show the closing block and the `ending @` line on stderr.
pub fn print_footer(report: &ScanReport) {
    crate::ui::footer(footer_rows(report));
}

/// Print the results table followed by the closing block.
///
/// The CLI calls [`print_results`] and [`print_footer`] separately so the
/// report lines can sit between them; this is the two in one call. The output
/// goes to stderr through [`crate::ui`] and appears only once that is
/// initialised.
pub fn print_summary(report: &ScanReport) {
    print_results(report);
    print_footer(report);
}

/// Show every file of `report` that was not announced while it was written
/// (merged free-stream results, metadata recoveries), so the list of `[+]`
/// lines always equals the report.
pub fn announce_remaining_findings(report: &ScanReport) {
    let all: Vec<crate::ui::Finding> = report.files.iter().map(ui_finding).collect();
    crate::ui::findings_not_shown(&all);
}

#[cfg(test)]
#[allow(clippy::indexing_slicing, clippy::unwrap_used, clippy::expect_used)]
mod h39_tests {
    use super::*;

    /// D-143 (LZ-09): B-06 fragment recovery is opt-in for library callers,
    /// as it is for `lazare scan` without `--fragment-recovery`.
    #[test]
    fn d143_fragment_recovery_is_off_by_default() {
        assert!(!ScanOptions::default().fragment_recovery);
    }

    /// H-39 P6: the footer pass must not read past the last head's usable
    /// window. A footer beyond it can never be joined, so scanning there only
    /// costs I/O (the sparse multi-GiB p4 regression).
    #[test]
    fn footer_scan_stops_at_head_window() {
        let len = 4 * 1024 * 1024u64;
        let footer = 3 * 1024 * 1024u64;
        let mut data = vec![0u8; len as usize];
        data[footer as usize..footer as usize + 2].copy_from_slice(&[0xFF, 0xD9]);
        let window = 1024 * 1024u64;

        let source = CountingSource::new(data.clone());
        let extents = [Extent { offset: 0, len }];
        let budget = MemoryBudget::new(64 * 1024 * 1024);
        let found = find_footers(
            &source,
            &extents,
            &[FileType::Jpeg],
            &ScanOptions::default(),
            &budget,
            window,
        )
        .unwrap();
        assert!(found[&FileType::Jpeg].is_empty());
        // Chunks read one 16-byte overlap past the window; nothing past that.
        assert!(
            source.max_read_end.load(Ordering::SeqCst) <= window + 16,
            "footer scan read to {} for a {} byte window",
            source.max_read_end.load(Ordering::SeqCst),
            window
        );

        let source = CountingSource::new(data);
        let found = find_footers(
            &source,
            &extents,
            &[FileType::Jpeg],
            &ScanOptions::default(),
            &budget,
            len,
        )
        .unwrap();
        assert_eq!(found[&FileType::Jpeg], vec![footer + 2]);
    }

    /// H-39 P4: the cached `tail_plausible` flag must be byte-for-byte the same
    /// decision as the uncached 32-byte probe it replaces.
    #[test]
    fn cached_tail_probe_matches_uncached_probe() {
        const CLUSTER: usize = 4096;
        let mut data = vec![0u8; CLUSTER * 6];
        let at = |index: usize| index * CLUSTER;
        // 0: zeros; 1: JPEG header; 2: ordinary bytes; 3: zero prefix with a
        // non-zero second half; 4: PNG header; 5: PDF header.
        data[at(1)..at(1) + 3].copy_from_slice(&[0xFF, 0xD8, 0xFF]);
        for byte in &mut data[at(2)..at(3)] {
            *byte = 0x41;
        }
        data[at(4)..at(4) + 8].copy_from_slice(b"\x89PNG\r\n\x1a\n");
        data[at(5)..at(5) + 5].copy_from_slice(b"%PDF-");
        let source = CountingSource::new(data);
        let extent_end = (CLUSTER * 6) as u64;
        let flags = gap_cluster_flags(
            &source,
            0,
            CLUSTER as u64,
            extent_end / CLUSTER as u64 + 1,
            &Stop::new(Instant::now(), Duration::ZERO, None),
            Instant::now() + Duration::from_secs(60),
        )
        .unwrap();
        for (index, flag) in flags.tail_plausible.iter().enumerate().take(6) {
            let offset = at(index) as u64;
            assert_eq!(
                *flag,
                tail_window_plausible(&source, offset),
                "cluster {index} decided differently by the cached flag"
            );
        }
    }

    /// D-143 (LZ-04): flags for an extent larger than the budget are never
    /// allocated for the whole extent. The head gets flags for the clusters
    /// it can join, charged to the budget while it holds them; with no room
    /// at all it gets empty flags. A cache hit shares the cached flags.
    #[test]
    fn d143_gap_flags_are_charged_before_allocation() {
        const CLUSTER: u64 = 4096;
        let source = CountingSource::new(vec![0u8; 64 * CLUSTER as usize]);
        let stop = Stop::new(Instant::now(), Duration::ZERO, None);
        // A 4 TiB extent would need 3 GiB of flags; the budget is 64 KiB.
        let request = GapFlagRequest {
            key: (0, CLUSTER, 4u64 << 40),
            head: 8 * CLUSTER,
            span: 16 * CLUSTER,
            deadline: Instant::now() + Duration::from_secs(60),
        };
        // Room for this head's clusters but not for a two-block window
        // (D-144): the window is held by the guard and not cached.
        let budget = MemoryBudget::new(gap_flag_bytes(17) + 8);
        let mut cache = GapFlagCache::default();
        let (flags, permit) = cache.fetch(&source, &budget, &stop, &request);
        assert_eq!(flags.start, 8 * CLUSTER);
        assert_eq!(flags.filler.len(), 17);
        assert!(flags.bytes() <= gap_flag_bytes(17));
        assert!(flags.filler(8 * CLUSTER));
        assert!(!flags.filler(7 * CLUSTER), "before the window is unknown");
        assert_eq!(
            permit.as_ref().map(BudgetGuard::held),
            Some(gap_flag_bytes(17))
        );
        assert!(cache.entries.is_empty() && cache.windows.is_empty());
        drop(permit);
        assert_eq!(*budget.used.lock().unwrap(), 0);
        let budget = MemoryBudget::new(64 * 1024);

        // No room even for the window: empty flags, nothing charged.
        let tiny = MemoryBudget::new(8);
        let (flags, permit) = cache.fetch(&source, &tiny, &stop, &request);
        assert!(flags.filler.is_empty() && permit.is_none());
        assert_eq!(*tiny.used.lock().unwrap(), 0);

        // An extent that fits is cached once and shared on a hit.
        let small = GapFlagRequest {
            key: (0, CLUSTER, 64 * CLUSTER),
            ..request
        };
        let (first, permit) = cache.fetch(&source, &budget, &stop, &small);
        assert!(permit.is_none());
        let (second, _) = cache.fetch(&source, &budget, &stop, &small);
        assert!(Arc::ptr_eq(&first, &second));
        assert_eq!(cache.bytes, first.bytes());
        assert_eq!(*budget.used.lock().unwrap(), cache.bytes);
        budget.release(cache.bytes);
    }

    /// D-144 (LZ-14): the report's commit comes from the marker string that
    /// `scripts/check_dist.sh` reads out of a binary it cannot run.
    #[test]
    fn d144_build_commit_comes_from_the_marker() {
        let marker = format!("lazare-build-commit={}\0", build_commit());
        assert_eq!(BUILD_COMMIT_MARKER, marker);
        assert_eq!(build_commit(), env!("LAZARE_GIT_COMMIT"));
    }

    /// D-144 (LZ-16): when the extent is too large to cache whole, heads in
    /// the same span-sized block share one cached window instead of each
    /// re-reading their clusters; the window cache stays bounded and charged.
    #[test]
    fn d144_nearby_heads_share_a_cached_window() {
        const CLUSTER: u64 = 4096;
        let source = CountingSource::new(vec![0u8; 256 * CLUSTER as usize]);
        let stop = Stop::new(Instant::now(), Duration::ZERO, None);
        let request = |head: u64| GapFlagRequest {
            key: (0, CLUSTER, 4u64 << 40),
            head,
            span: 16 * CLUSTER,
            deadline: Instant::now() + Duration::from_secs(60),
        };
        let budget = MemoryBudget::new(64 * 1024);
        let mut cache = GapFlagCache::default();

        let (first, permit) = cache.fetch(&source, &budget, &stop, &request(18 * CLUSTER));
        assert!(permit.is_none(), "the window is cached, not guarded");
        assert_eq!(first.start, 16 * CLUSTER, "aligned to the block");
        assert_eq!(first.filler.len(), 32, "two blocks cover head + span");
        assert!(first.filler(18 * CLUSTER) && first.filler(34 * CLUSTER));
        let reads = source.reads.load(Ordering::SeqCst);
        assert!(reads > 0);

        // Another head in the same block: no new reads, same flags.
        let (second, permit) = cache.fetch(&source, &budget, &stop, &request(31 * CLUSTER));
        assert!(permit.is_none());
        assert!(Arc::ptr_eq(&first, &second));
        assert_eq!(source.reads.load(Ordering::SeqCst), reads);

        // Heads in later blocks add windows up to the bound; the oldest is
        // evicted and its bytes released.
        for block in 2..2 + GAP_FLAG_WINDOWS as u64 {
            let _ = cache.fetch(&source, &budget, &stop, &request(block * 16 * CLUSTER));
        }
        assert_eq!(cache.windows.len(), GAP_FLAG_WINDOWS);
        assert!(cache
            .windows
            .iter()
            .all(|(_, flags, _)| !Arc::ptr_eq(flags, &first)));
        assert_eq!(cache.bytes, GAP_FLAG_WINDOWS as u64 * gap_flag_bytes(32));
        assert_eq!(*budget.used.lock().unwrap(), cache.bytes);

        // A tighter budget evicts the cached windows before giving up on one.
        let tight = MemoryBudget::new(gap_flag_bytes(32));
        let mut cache = GapFlagCache::default();
        let _ = cache.fetch(&source, &tight, &stop, &request(0));
        let (flags, permit) = cache.fetch(&source, &tight, &stop, &request(64 * CLUSTER));
        assert!(permit.is_none());
        assert_eq!(flags.start, 64 * CLUSTER);
        assert_eq!(cache.windows.len(), 1);
        assert_eq!(*tight.used.lock().unwrap(), gap_flag_bytes(32));
        budget.release(GAP_FLAG_WINDOWS as u64 * gap_flag_bytes(32));
        assert_eq!(*budget.used.lock().unwrap(), 0);
    }

    /// H-39: keeping the best `limit` joins in a heap yields exactly the same
    /// prefix (and order) as a full sort followed by truncation.
    #[test]
    fn bounded_join_pool_matches_sort_truncate() {
        let joins: Vec<FragmentJoin> = (0..64u64)
            .map(|index| FragmentJoin {
                cut: 1_000 + index * 8,
                tail_start: 2_000 + index * 8,
                footer_end: 3_000 + index * 8,
                gap_clusters: index % 7 + 1,
                gap_matches: index % 3,
                png_oracle: false,
            })
            .collect();
        for limit in [1usize, 2, 5, 16, 64, 128] {
            let mut pool = BinaryHeap::new();
            for join in &joins {
                offer_join(&mut pool, limit, *join);
            }
            let mut got: Vec<FragmentJoin> = pool.into_iter().map(|ranked| ranked.join).collect();
            got.sort_by_key(join_rank);
            let mut expected = joins.clone();
            expected.sort_by_key(join_rank);
            expected.truncate(limit);
            let got_keys: Vec<JoinRank> = got.iter().map(join_rank).collect();
            let expected_keys: Vec<JoinRank> = expected.iter().map(join_rank).collect();
            assert_eq!(got_keys, expected_keys, "limit {limit}");
        }
    }

    struct CountingSource {
        data: Vec<u8>,
        max_read_end: AtomicU64,
        reads: AtomicU64,
    }

    impl CountingSource {
        fn new(data: Vec<u8>) -> Self {
            Self {
                data,
                max_read_end: AtomicU64::new(0),
                reads: AtomicU64::new(0),
            }
        }
    }

    impl ImageSource for CountingSource {
        fn len(&self) -> u64 {
            self.data.len() as u64
        }

        fn read_at(&self, offset: u64, buf: &mut [u8]) -> std::io::Result<usize> {
            self.reads.fetch_add(1, Ordering::SeqCst);
            let start = usize::try_from(offset)
                .unwrap_or(usize::MAX)
                .min(self.data.len());
            let take = buf.len().min(self.data.len() - start);
            buf[..take].copy_from_slice(&self.data[start..start + take]);
            let end = (start + take) as u64;
            self.max_read_end.fetch_max(end, Ordering::SeqCst);
            Ok(take)
        }
    }
}

#[cfg(test)]
#[allow(clippy::indexing_slicing, clippy::unwrap_used, clippy::expect_used)]
mod h38_tests {
    use super::*;

    struct VecSource(Vec<u8>);

    impl ImageSource for VecSource {
        fn len(&self) -> u64 {
            self.0.len() as u64
        }

        fn read_at(&self, offset: u64, buf: &mut [u8]) -> std::io::Result<usize> {
            let start = usize::try_from(offset)
                .unwrap_or(usize::MAX)
                .min(self.0.len());
            let take = buf.len().min(self.0.len() - start);
            buf[..take].copy_from_slice(&self.0[start..start + take]);
            Ok(take)
        }
    }

    /// H-38: the one-pass worker must keep exactly the candidate prefix and
    /// count that the historical count-then-scan pair produced.
    #[test]
    fn single_pass_keeps_the_scan_task_prefix() {
        let mut data = vec![0u8; 64 * 1024];
        data[100..104].copy_from_slice(&[0xFF, 0xD8, 0xFF, 0xE0]);
        data[20_000..20_008].copy_from_slice(b"\x89PNG\r\n\x1a\n");
        data[40_000..40_008].copy_from_slice(b"%PDF-1.4");
        data[60_000..60_004].copy_from_slice(&[0xFF, 0xD8, 0xFF, 0xE0]);
        let source = VecSource(data.clone());
        let opts = ScanOptions::default();
        let stop = Stop::new(Instant::now(), Duration::ZERO, None);
        let types = [FileType::Jpeg, FileType::Png, FileType::Pdf];
        let ctx = CandidateScanCtx {
            source: &source,
            types: &types,
            opts: &opts,
            volumes: &[],
            stop: &stop,
        };
        let task = Task {
            start: 0,
            scan_len: data.len() as u64,
            read_len: data.len() as u64,
            extent_end: data.len() as u64,
            extent_id: 0,
        };
        let combined = count_scan_task(&ctx, &task, &mut Vec::new()).unwrap();
        assert_eq!(combined.count, 4);
        let mut scan_scratch = Vec::new();
        let expected = scan_task(
            &ctx,
            &task,
            &Progress::new(data.len() as u64),
            combined.count,
            &mut scan_scratch,
        )
        .unwrap();
        assert_eq!(combined.hits.len(), expected.len());
        for (got, want) in combined.hits.iter().zip(&expected) {
            assert_eq!((got.offset, got.kind), (want.offset, want.kind));
        }
    }

    /// H-38: the bounded hit list must stop at the cap while the count stays
    /// authoritative, so `find_candidates` knows when to re-read.
    #[test]
    fn single_pass_caps_the_hit_list_but_not_the_count() {
        let mut data = vec![0u8; (SCAN_HITS_PER_TASK + 8) * 8];
        for index in 0..SCAN_HITS_PER_TASK + 8 {
            let at = index * 8;
            data[at..at + 4].copy_from_slice(&[0xFF, 0xD8, 0xFF, 0xE0]);
        }
        let source = VecSource(data);
        let opts = ScanOptions::default();
        let stop = Stop::new(Instant::now(), Duration::ZERO, None);
        let ctx = CandidateScanCtx {
            source: &source,
            types: &[FileType::Jpeg],
            opts: &opts,
            volumes: &[],
            stop: &stop,
        };
        let task = Task {
            start: 0,
            scan_len: source.0.len() as u64,
            read_len: source.0.len() as u64,
            extent_end: source.0.len() as u64,
            extent_id: 0,
        };
        let combined = count_scan_task(&ctx, &task, &mut Vec::new()).unwrap();
        assert_eq!(combined.count, SCAN_HITS_PER_TASK + 8);
        assert_eq!(combined.hits.len(), SCAN_HITS_PER_TASK);
    }

    /// H-60: a source that trips the interrupt during its first read makes
    /// the walker abort. Such a chunk was not completely header-searched and
    /// must not be credited as read.
    struct TripSource {
        data: Vec<u8>,
        interrupt: Interrupt,
    }

    impl ImageSource for TripSource {
        fn len(&self) -> u64 {
            self.data.len() as u64
        }

        fn read_at(&self, offset: u64, buf: &mut [u8]) -> std::io::Result<usize> {
            self.interrupt.request();
            let start = usize::try_from(offset)
                .unwrap_or(usize::MAX)
                .min(self.data.len());
            let take = buf.len().min(self.data.len() - start);
            buf[..take].copy_from_slice(&self.data[start..start + take]);
            Ok(take)
        }
    }

    #[test]
    fn interrupted_walker_does_not_claim_the_chunk_as_read() {
        let mut data = vec![0u8; 4096];
        data[0..4].copy_from_slice(&[0xFF, 0xD8, 0xFF, 0xE0]);
        let interrupt = Interrupt::new();
        let source = TripSource {
            data,
            interrupt: interrupt.clone(),
        };
        let opts = ScanOptions::default();
        let stop = Stop::new(Instant::now(), Duration::ZERO, Some(interrupt));
        let ctx = CandidateScanCtx {
            source: &source,
            types: &[FileType::Jpeg],
            opts: &opts,
            volumes: &[],
            stop: &stop,
        };
        let task = Task {
            start: 0,
            scan_len: source.len(),
            read_len: source.len(),
            extent_end: source.len(),
            extent_id: 0,
        };
        let batch = count_scan_task(&ctx, &task, &mut Vec::new()).unwrap();
        assert!(
            !batch.read,
            "an aborted walker was credited as a fully read chunk"
        );
    }

    /// H-60: installing a scan replaces the handler target. A signal must not
    /// keep stopping the previous scan, and the second dispatch only asks the
    /// current scan to force, never exits from the handler.
    #[test]
    fn interrupt_handler_targets_only_the_latest_scan() {
        let first = install_interrupt_handler().unwrap();
        let second = install_interrupt_handler().unwrap();
        assert_eq!(super::interrupt::dispatch_interrupt(), 1);
        assert!(!first.requested(), "the replaced scan was interrupted");
        assert!(second.requested(), "the current scan was not interrupted");
        assert!(!second.forced(), "one signal must only request a stop");
        assert_eq!(super::interrupt::dispatch_interrupt(), 2);
        assert!(second.forced(), "the second signal must force the exit");
        // D-122: dispatching only counts; the exit of the third signal lives
        // in the ctrlc handler, so this call must return.
        assert_eq!(super::interrupt::dispatch_interrupt(), 3);
    }

    /// H-38: a failed temporary-file cleanup is visible as a warning instead
    /// of being silently discarded.
    #[test]
    fn cleanup_failure_is_reported() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("not-a-file");
        std::fs::create_dir(&path).unwrap();
        let mut warnings = Vec::new();
        let mut stats = ScanStats::default();
        discard_output_tmp(&path, &mut warnings, &mut stats);
        assert_eq!(stats.cleanup_failed, 1);
        assert!(
            warnings
                .iter()
                .any(|warning| warning.code == "OUTPUT_CLEANUP_FAILED"),
            "no cleanup warning: {warnings:?}"
        );
    }
}

#[cfg(test)]
#[allow(clippy::indexing_slicing, clippy::unwrap_used, clippy::expect_used)]
mod h42_tests {
    use super::*;

    fn region(offset: u64, len: u64) -> UnreadableRegion {
        UnreadableRegion {
            offset,
            len,
            reason: "test".into(),
            detail: None,
        }
    }

    /// H-42/P17: the snapshot is recorded in completion order, so queries must
    /// not assume it is sorted or that region ends are monotone.
    #[test]
    fn unreadable_index_handles_unsorted_overlapping_regions() {
        let index = UnreadableIndex::new(&[region(100, 10), region(10, 20), region(15, 5)]);
        assert_eq!(index.overlapping(0, 10).map(|r| (r.offset, r.len)), None);
        assert_eq!(
            index.overlapping(0, 11).map(|r| (r.offset, r.len)),
            Some((10, 20))
        );
        assert_eq!(
            index.overlapping(5, 16).map(|r| (r.offset, r.len)),
            Some((10, 20))
        );
        assert_eq!(index.overlapping(30, 35).map(|r| (r.offset, r.len)), None);
        assert_eq!(
            index.overlapping(35, 101).map(|r| (r.offset, r.len)),
            Some((100, 10))
        );
        assert_eq!(
            index.overlapping(105, 106).map(|r| (r.offset, r.len)),
            Some((100, 10))
        );

        // A long region after a short one makes the end offsets non-monotone.
        let index = UnreadableIndex::new(&[region(0, 5), region(10, 1000)]);
        assert_eq!(
            index.overlapping(500, 520).map(|r| (r.offset, r.len)),
            Some((10, 1000))
        );
        assert_eq!(index.overlapping(6, 10).map(|r| (r.offset, r.len)), None);
        assert_eq!(index.overlapping(7, 7).map(|r| (r.offset, r.len)), None);
    }

    /// H-42/P16: repeated warnings for the same `(code, type)` collapse into
    /// the first entry with an additive count; a single warning keeps the old
    /// report shape (`count` omitted), and a different type does not collapse.
    #[test]
    fn warnings_aggregate_by_code_and_type_with_a_count() {
        let warnings = vec![
            Warning::for_candidate("TRUNCATED_TOO_LARGE", "first", FileType::Jpeg, 10, 100),
            Warning::for_candidate("TRUNCATED_TOO_LARGE", "second", FileType::Jpeg, 20, 200),
            Warning::for_candidate("TRUNCATED_TOO_LARGE", "png", FileType::Png, 30, 300),
            Warning::new("FS_DETECTION_FAILED", "one"),
            Warning::new("FS_DETECTION_FAILED", "two"),
        ];
        let aggregated = aggregate_warnings(warnings);
        assert_eq!(aggregated.len(), 3);
        assert_eq!(aggregated[0].message, "first");
        assert_eq!(aggregated[0].offset, Some(10));
        assert_eq!(aggregated[0].size, Some(100));
        assert_eq!(aggregated[0].count, Some(2));
        assert_eq!(aggregated[1].file_type, Some(FileType::Png));
        assert_eq!(aggregated[1].count, None);
        assert_eq!(aggregated[2].code, "FS_DETECTION_FAILED");
        assert_eq!(aggregated[2].count, Some(2));

        let repeated = serde_json::to_value(&aggregated[0]).unwrap();
        assert_eq!(repeated["count"], 2);
        let single = serde_json::to_value(&aggregated[1]).unwrap();
        assert!(
            single.get("count").is_none(),
            "a single warning keeps the pre-H-42 shape: {single}"
        );
    }

    fn wait_for_waiters(budget: &MemoryBudget, target: usize) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while budget.waiters.load(Ordering::SeqCst) < target {
            assert!(
                Instant::now() < deadline,
                "waiter count did not reach {target}"
            );
            std::thread::yield_now();
        }
    }

    /// H-42/P8: eight threads under a small cap must keep making progress and
    /// release every permit.
    #[test]
    fn concurrent_reserve_and_release_terminates() {
        let budget = Arc::new(MemoryBudget::new(256));
        let mut handles = Vec::new();
        for thread in 0..8u64 {
            let budget = Arc::clone(&budget);
            handles.push(std::thread::spawn(move || {
                let mut state = 0x9E37_79B9_7F4A_7C15u64 ^ thread;
                for _ in 0..2_000 {
                    state ^= state << 13;
                    state ^= state >> 7;
                    state ^= state << 17;
                    let bytes = state % 128 + 1;
                    let guard = BudgetGuard::reserve(&budget, bytes, "stress").unwrap();
                    drop(guard);
                }
            }));
        }
        for handle in handles {
            handle.join().unwrap();
        }
        assert_eq!(*budget.used.lock().unwrap(), 0, "permits leaked");
        assert_eq!(budget.waiters.load(Ordering::SeqCst), 0);
    }

    /// H-48: the growth probe never waits, leaves the accounting unchanged
    /// when the delta does not fit, and a later fit is charged exactly once
    /// through `absorb`.
    #[test]
    fn try_reserve_is_non_blocking_and_absorb_extends_the_guard() {
        let budget = MemoryBudget::new(100);
        let mut guard = BudgetGuard::reserve(&budget, 60, "initial").unwrap();
        assert!(!budget.try_reserve(50, "growth").unwrap());
        assert_eq!(*budget.used.lock().unwrap(), 60);
        assert!(budget.try_reserve(40, "growth").unwrap());
        guard.absorb(40);
        assert_eq!(guard.bytes, 100);
        assert_eq!(*budget.used.lock().unwrap(), 100);
        drop(guard);
        assert_eq!(*budget.used.lock().unwrap(), 0);
    }

    /// H-42/P8 guard: `notify_one` is unsafe with unequal waiters. A 100-byte
    /// waiter is queued first, then a 10-byte waiter; 95 of the 100-byte
    /// budget is held and 5 bytes are released. Only the 10-byte waiter fits.
    /// Waking just the first (100-byte) waiter leaves the fitting one asleep,
    /// which this timeout detects.
    #[test]
    fn release_wakes_a_fitting_waiter_not_only_the_largest() {
        use std::sync::mpsc;

        let budget = Arc::new(MemoryBudget::new(100));
        let held90 = BudgetGuard::reserve(&budget, 90, "held90").unwrap();
        let held5 = BudgetGuard::reserve(&budget, 5, "held5").unwrap();

        let (done_tx, done_rx) = mpsc::channel();
        let big = {
            let budget = Arc::clone(&budget);
            let done = done_tx.clone();
            std::thread::spawn(move || {
                let guard = BudgetGuard::reserve(&budget, 100, "big").unwrap();
                done.send("big").unwrap();
                drop(guard);
            })
        };
        wait_for_waiters(&budget, 1);
        let small = {
            let budget = Arc::clone(&budget);
            let done = done_tx.clone();
            std::thread::spawn(move || {
                let guard = BudgetGuard::reserve(&budget, 10, "small").unwrap();
                done.send("small").unwrap();
                drop(guard);
            })
        };
        wait_for_waiters(&budget, 2);

        drop(held5);
        assert_eq!(
            done_rx.recv_timeout(Duration::from_secs(10)),
            Ok("small"),
            "only the 10-byte waiter fits after the 5-byte release"
        );
        drop(held90);
        assert_eq!(done_rx.recv_timeout(Duration::from_secs(10)), Ok("big"));
        big.join().unwrap();
        small.join().unwrap();
        assert_eq!(budget.waiters.load(Ordering::SeqCst), 0);
    }

    /// H-53: two workers each hold 40 of 100 and each need 90. Both holders
    /// fit initially (80 <= 100), but 40 + 90 does not. A blocking `reserve`
    /// waits while still holding, so neither can proceed; `exchange` releases
    /// first and both finish.
    #[test]
    fn exchange_breaks_the_hold_and_wait_cycle() {
        use std::sync::mpsc;
        use std::sync::Barrier;

        let budget = Arc::new(MemoryBudget::new(100));
        let barrier = Arc::new(Barrier::new(2));
        let stop = Stop::new(Instant::now(), Duration::ZERO, None);
        let (done_tx, done_rx) = mpsc::channel();
        let deadline = Instant::now() + Duration::from_secs(10);
        std::thread::scope(|scope| {
            for _ in 0..2 {
                let budget = Arc::clone(&budget);
                let barrier = Arc::clone(&barrier);
                let stop = stop.clone();
                let done = done_tx.clone();
                scope.spawn(move || {
                    let mut held = BudgetGuard::reserve(&budget, 40, "held").unwrap();
                    barrier.wait();
                    budget
                        .exchange(held.held(), 90, "exchange", &stop)
                        .expect("both fitting exchanges must succeed");
                    held.disarm();
                    drop(BudgetGuard::assume(&budget, 90));
                    done.send(()).unwrap();
                });
            }
        });
        for _ in 0..2 {
            let left = deadline.saturating_duration_since(Instant::now());
            done_rx
                .recv_timeout(left)
                .expect("exchange must not deadlock");
        }
        assert_eq!(*budget.used.lock().unwrap(), 0, "permits leaked");
        assert_eq!(budget.waiters.load(Ordering::SeqCst), 0);
    }

    /// H-53 follow-up (L1): a request that can never fit is a precondition
    /// failure. `exchange` returns it before it touches the accounting, so the
    /// caller keeps (and later releases) the permit it still owns. The bug was
    /// the caller disarming its guard after this error: the permit was lost for
    /// the rest of the scan and every later untimed reservation waited for
    /// memory that nothing would ever release. This test pins the contract the
    /// caller now relies on; the CLI-level proof is
    /// `tests/repair_budget.rs::repair_that_cannot_fit_the_budget_keeps_the_file_and_does_not_hang`.
    #[test]
    fn exchange_too_large_leaves_the_held_permit_untouched() {
        let budget = MemoryBudget::new(100);
        let stop = Stop::new(Instant::now(), Duration::ZERO, None);
        let mut held = BudgetGuard::reserve(&budget, 60, "held").unwrap();
        let result = budget.exchange(held.held(), 101, "too large", &stop);
        assert!(
            matches!(result, Err(BudgetWaitError::TooLarge(_))),
            "unexpected result: {result:?}"
        );
        assert_eq!(
            *budget.used.lock().unwrap(),
            60,
            "TooLarge must not consume the caller's permit"
        );
        held.release();
        assert_eq!(*budget.used.lock().unwrap(), 0, "permits leaked");
    }

    /// H-53: the other failures happen after the old permit was given back, so
    /// the caller must `disarm`; the budget then holds only what others own.
    #[test]
    fn exchange_interrupted_consumes_the_old_permit() {
        let budget = MemoryBudget::new(100);
        let interrupt = Interrupt::new();
        let stop = Stop::new(Instant::now(), Duration::ZERO, Some(interrupt.clone()));
        let other = BudgetGuard::reserve(&budget, 50, "other").unwrap();
        let mut held = BudgetGuard::reserve(&budget, 40, "held").unwrap();
        interrupt.request();
        let result = budget.exchange(held.held(), 80, "interrupted", &stop);
        held.disarm();
        assert!(
            matches!(result, Err(BudgetWaitError::Interrupted)),
            "unexpected result: {result:?}"
        );
        assert_eq!(
            *budget.used.lock().unwrap(),
            50,
            "the interrupted exchange gave back its 40 bytes and kept the other owner's 50"
        );
        drop(other);
        assert_eq!(*budget.used.lock().unwrap(), 0, "permits leaked");
    }

    /// H-53: a waiter parked for memory must wake on the stop controller
    /// instead of waiting forever. The 50 ms poll bounds the response.
    #[test]
    fn interruptible_reserve_returns_within_one_poll_after_stop() {
        use std::sync::mpsc;

        let budget = Arc::new(MemoryBudget::new(100));
        let held = BudgetGuard::reserve(&budget, 100, "held").unwrap();
        let interrupt = Interrupt::new();
        let stop = Stop::new(Instant::now(), Duration::ZERO, Some(interrupt.clone()));
        let (done_tx, done_rx) = mpsc::channel();
        std::thread::scope(|scope| {
            let worker_budget = Arc::clone(&budget);
            let done = done_tx.clone();
            scope.spawn(move || {
                let result = worker_budget.reserve_interruptible(50, "blocked", &stop);
                done.send(result).unwrap();
            });
            wait_for_waiters(&budget, 1);
            let signalled = Instant::now();
            interrupt.request();
            let result = done_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("stop must wake the waiter");
            assert!(
                matches!(result, Err(BudgetWaitError::Interrupted)),
                "unexpected result: {result:?}"
            );
            assert!(
                signalled.elapsed() < Duration::from_millis(200),
                "waiter took {:?} to honour stop",
                signalled.elapsed()
            );
        });
        drop(held);
        assert_eq!(*budget.used.lock().unwrap(), 0, "permits leaked");
        assert_eq!(budget.waiters.load(Ordering::SeqCst), 0);
    }
}

#[cfg(test)]
#[allow(clippy::indexing_slicing, clippy::unwrap_used, clippy::expect_used)]
mod h50_tests {
    use super::*;

    fn collect(buf: &[u8], needle: &[u8]) -> Vec<usize> {
        let mut out = Vec::new();
        for_each_header(buf, needle, |rel| {
            out.push(rel);
            true
        });
        out
    }

    fn expected(buf: &[u8], needle: &[u8]) -> Vec<usize> {
        memchr::memmem::find_iter(buf, needle).collect()
    }

    /// H-50: zero-page tiling must return exactly the whole-slice offsets,
    /// including needles at 4 KiB boundaries, inside zero pages and at the end.
    #[test]
    fn zero_page_walk_matches_the_whole_slice_walk() {
        let mut data = vec![0u8; 6 * 4096 + 37];
        for (i, b) in data.iter_mut().enumerate() {
            *b = (i.wrapping_mul(31).wrapping_add(7) % 251 + 1) as u8;
        }
        // Keep pages 1 and 4 fully zero; headers are placed only where they do
        // not turn those pages non-zero.
        data[4096..8192].fill(0);
        data[4 * 4096..5 * 4096].fill(0);
        for needle in [
            FileType::Jpeg.header(),
            FileType::Png.header(),
            FileType::Pdf.header(),
        ] {
            for &at in &[
                0usize,
                1,
                4088,
                4093,
                4095,
                8192,
                12280,
                16376,
                16381,
                20480,
                24568,
                24573,
                data.len() - needle.len(),
            ] {
                if let Some(slot) = data.get_mut(at..at + needle.len()) {
                    slot.copy_from_slice(needle);
                }
            }
            assert_eq!(
                collect(&data, needle),
                expected(&data, needle),
                "{needle:?}"
            );
        }
        // One shared walker serves all types without changing any list.
        let walker = HeaderWalker::new(&data);
        for needle in [
            FileType::Jpeg.header(),
            FileType::Png.header(),
            FileType::Pdf.header(),
        ] {
            let mut shared = Vec::new();
            walker.for_each(&data, needle, |rel| {
                shared.push(rel);
                true
            });
            assert_eq!(shared, expected(&data, needle), "shared {needle:?}");
        }

        // Boundary-straddling placements turn the touched page non-zero; the
        // walk must still agree with the whole-slice search.
        let mut straddle = vec![0u8; 4 * 4096 + 9];
        for (i, b) in straddle.iter_mut().enumerate() {
            *b = (i.wrapping_mul(17).wrapping_add(3) % 250 + 1) as u8;
        }
        straddle[3 * 4096..4 * 4096].fill(0);
        for needle in [
            FileType::Jpeg.header(),
            FileType::Png.header(),
            FileType::Pdf.header(),
        ] {
            for &at in &[4090usize, 4093, 4095, 8190, 8191, 12285] {
                if let Some(slot) = straddle.get_mut(at..at + needle.len()) {
                    slot.copy_from_slice(needle);
                }
            }
            assert_eq!(
                collect(&straddle, needle),
                expected(&straddle, needle),
                "straddle {needle:?}"
            );
        }
    }

    #[test]
    fn zero_page_walk_stops_when_the_visitor_returns_false() {
        let mut data = vec![0u8; 3 * 4096];
        for (i, b) in data.iter_mut().enumerate() {
            *b = (i.wrapping_mul(13).wrapping_add(5) % 249 + 2) as u8;
        }
        data[4096..8192].fill(0);
        let needle = FileType::Jpeg.header();
        for &at in &[0usize, 100, 4093, 8192, 12000] {
            data[at..at + needle.len()].copy_from_slice(needle);
        }
        let all = expected(&data, needle);
        assert!(all.len() >= 3);
        let mut first_two = Vec::new();
        for_each_header(&data, needle, |rel| {
            first_two.push(rel);
            first_two.len() < 2
        });
        assert_eq!(first_two, all[..2]);
    }

    #[test]
    fn zero_containing_needle_uses_the_whole_slice() {
        let needle = b"\x00AB";
        let mut data = vec![0u8; 2 * 4096 + 5];
        for (i, b) in data.iter_mut().enumerate() {
            *b = (i % 7 + 1) as u8;
        }
        data[4096..8192].fill(0);
        for &at in &[0usize, 4094, 8190, 8191] {
            data[at..at + needle.len()].copy_from_slice(needle);
        }
        assert_eq!(collect(&data, needle), expected(&data, needle));
    }
}

/// D-121: the output-directory warning follows any group or world write bit
/// again, and a directory the run creates is never wider than `0o755`.
#[cfg(all(test, unix))]
#[allow(clippy::unwrap_used)]
mod d121_tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn warns(mode: u32) -> bool {
        let dir = tempfile::tempdir().unwrap();
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(mode)).unwrap();
        insecure_output_dir_warning(dir.path()).is_some()
    }

    fn mode_of(path: &Path) -> u32 {
        fs::metadata(path).unwrap().permissions().mode() & 0o7777
    }

    #[test]
    fn a_group_or_world_writable_output_directory_is_reported() {
        for mode in [0o700, 0o750, 0o755, 0o555] {
            assert!(!warns(mode), "mode {mode:04o} must not warn");
        }
        // Another user (group member or anyone) can create entries: warn,
        // sticky or setgid or not.
        for mode in [0o770, 0o775, 0o707, 0o757, 0o777, 0o1777, 0o2775] {
            assert!(warns(mode), "mode {mode:04o} must warn");
        }
    }

    #[test]
    fn a_directory_created_for_the_run_is_never_group_or_world_writable() {
        // Whatever umask this test process runs under: the requested mode is
        // 0o755 and a umask only removes bits.
        let dir = tempfile::tempdir().unwrap();
        let nested = dir.path().join("a").join("b");
        prepare_output_dir(&nested, false).unwrap();
        for created in [dir.path().join("a"), nested.clone()] {
            let mode = mode_of(&created);
            assert_eq!(mode & 0o022, 0, "{created:?} is {mode:04o}");
            assert_eq!(mode & !0o755, 0, "{created:?} is wider than 0755");
        }
        assert!(insecure_output_dir_warning(&nested).is_none());
    }

    #[test]
    fn an_existing_output_directory_keeps_its_mode() {
        let dir = tempfile::tempdir().unwrap();
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o775)).unwrap();
        prepare_output_dir(dir.path(), false).unwrap();
        assert_eq!(mode_of(dir.path()), 0o775);
    }

    #[test]
    fn a_missing_or_non_directory_output_path_is_not_reported() {
        let dir = tempfile::tempdir().unwrap();
        assert!(insecure_output_dir_warning(&dir.path().join("absent")).is_none());
        let file = dir.path().join("plain");
        fs::write(&file, b"x").unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o777)).unwrap();
        assert!(insecure_output_dir_warning(&file).is_none());
    }
}

/// D-127: B-06 looks past a PDF carve for another footer.
#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod d127_tests {
    use super::*;
    use crate::io::tests::MemSource;

    const CARVE_END: u64 = 100;

    /// A 100-byte carve with `after` behind it; the candidate's extent ends at
    /// `extent_end`, or at the end of the data.
    fn follows(after: &[u8], extent_end: Option<u64>) -> bool {
        let mut data = vec![b'x'; usize::try_from(CARVE_END).unwrap()];
        data.extend_from_slice(after);
        let extent_end = extent_end.unwrap_or(data.len() as u64);
        let candidate = Candidate {
            offset: 0,
            extent_end,
            extent_id: 0,
            kind: FileType::Pdf,
        };
        let stop = Stop::new(Instant::now(), Duration::ZERO, None);
        footer_follows_carve(&MemSource::new(data), &candidate, CARVE_END, &stop)
    }

    #[test]
    fn another_footer_after_the_carve_is_seen() {
        assert!(follows(b"\0\0\0\0 more of the file %%EOF\n", None));
        assert!(!follows(b"\0\0\0\0 nothing that ends a file", None));
        assert!(!follows(b"", None));
    }

    #[test]
    fn the_next_document_header_ends_the_reach() {
        assert!(
            !follows(b"\0\0%PDF-1.4\n1 0 obj\nendobj\n%%EOF\n", None),
            "a footer behind the next header belongs to that document"
        );
        assert!(follows(b"\0..%%EOF\n\0%PDF-1.4\n", None));
    }

    #[test]
    fn the_reach_and_the_extent_bound_the_look() {
        let mut far = vec![0u8; usize::try_from(TRAILING_FOOTER_REACH).unwrap()];
        far.extend_from_slice(b"%%EOF\n");
        assert!(
            !follows(&far, None),
            "a footer beyond the reach is not seen"
        );
        let mut near = vec![0u8; usize::try_from(TRAILING_FOOTER_REACH).unwrap() - 8];
        near.extend_from_slice(b"%%EOF\n");
        assert!(follows(&near, None), "a footer inside the reach is seen");
        // The footer is there, but the extent ends before it.
        assert!(!follows(b"\0\0\0%%EOF\n", Some(CARVE_END + 2)));
        assert!(follows(b"\0\0\0%%EOF\n", Some(CARVE_END + 8)));
    }
}
