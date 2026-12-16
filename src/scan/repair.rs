//! Repair of an incomplete candidate (`--repair`) and the validation detail of a
//! carved file.

use super::*;

pub(super) struct RepairState {
    pub(super) attempted: bool,
    pub(super) suffix: Vec<u8>,
    pub(super) replacement: Option<Vec<u8>>,
    pub(super) repaired: bool,
    pub(super) post_repair_score: Option<u8>,
    pub(super) sha256_output: Option<String>,
    pub(super) sha256_original: Option<String>,
    pub(super) recovered_rows: Option<u32>,
    pub(super) total_rows: Option<u32>,
    pub(super) detail: Option<ValidationDetail>,
    pub(super) note: Option<String>,
    pub(super) reason: Option<String>,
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
pub(super) struct RepairAttempt<'a, 'b, 'g> {
    pub(super) cand: &'a Candidate,
    pub(super) analysis: &'a mut Analysis,
    pub(super) prefix: &'a [u8],
    pub(super) end: usize,
    pub(super) opts: &'a ScanOptions,
    pub(super) limits: ValidationLimits,
    pub(super) budget: &'b MemoryBudget,
    /// H-53: the carve buffer permit. The repair stage exchanges it for the
    /// rebuilt-file permit instead of waiting while holding it.
    pub(super) carve_guard: &'g mut BudgetGuard<'b>,
    pub(super) stop: &'a Stop,
    pub(super) work: &'a mut WorkCounter,
    pub(super) work_limit: u64,
    pub(super) attempted: bool,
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

pub(super) fn attempt_repair(ctx: RepairAttempt<'_, '_, '_>) -> Result<RepairState, CarveOutcome> {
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
pub(super) struct DetailInputs<'a> {
    pub(super) cand: &'a Candidate,
    pub(super) analysis: &'a Analysis,
    pub(super) prefix: &'a [u8],
    pub(super) end: usize,
    pub(super) opts: &'a ScanOptions,
    pub(super) limits: ValidationLimits,
    pub(super) work_limit: u64,
}

pub(super) fn validation_detail_for(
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
