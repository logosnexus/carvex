//! Post-filtering of carve outcomes: counters, nested and duplicate suppression,
//! work-limit and `--min-score` warnings.

use super::*;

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

pub(super) fn postfilter(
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
