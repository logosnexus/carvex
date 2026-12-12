//! The in-place status line: a pure formatter and a rate estimator.
//!
//! The line is ASCII only and never contains a user-supplied string (no
//! paths), so its width is exactly its character count and it can never wrap
//! or inject control sequences. It is redrawn with a carriage return and
//! padding, which every console understands without VT processing.

use super::term::{hms, truncate_end};
use crate::util::human_size;
use std::time::Duration;

/// What one progress phase counts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unit {
    /// Bytes read from the image (shown with binary units).
    Bytes,
    /// Whole items such as candidates or files.
    Items,
}

/// One frame of the status line.
#[derive(Clone, Copy, Debug)]
pub(crate) struct StatusView<'a> {
    pub(crate) label: &'a str,
    pub(crate) unit: Unit,
    pub(crate) done: u64,
    pub(crate) total: u64,
    /// Smoothed units per second; `0.0` while unknown.
    pub(crate) rate: f64,
    /// An extra live counter such as `("candidates", 1204)`.
    pub(crate) hits: Option<(&'a str, u64)>,
    /// Animation frame (any counter; wraps).
    pub(crate) spinner: usize,
    /// A stop was requested (first Ctrl+C).
    pub(crate) stopping: bool,
}

/// ASCII spinner frames, identical on every console.
const SPINNER: [char; 4] = ['|', '/', '-', '\\'];

/// Widest bar and narrowest bar worth drawing.
const BAR_MAX: usize = 30;
const BAR_MIN: usize = 10;

/// Longest ETA shown; beyond it the estimate is meaningless.
const ETA_CAP_SECS: u64 = 99 * 3600 + 59 * 60 + 59;

fn percent(view: &StatusView<'_>) -> f64 {
    if view.total == 0 {
        100.0
    } else {
        (view.done as f64 * 100.0 / view.total as f64).clamp(0.0, 100.0)
    }
}

/// Seconds left at the current rate, `None` while there is no usable rate.
pub(crate) fn eta_secs(done: u64, total: u64, rate: f64) -> Option<u64> {
    if done >= total {
        return Some(0);
    }
    if !rate.is_finite() || rate <= 0.0 {
        return None;
    }
    let secs = ((total - done) as f64 / rate).ceil();
    if !secs.is_finite() {
        return None;
    }
    // `Duration` is the checked float-to-integer conversion, so no `as` cast
    // is needed (the A10 cast lints, D-95). `secs` is positive and finite
    // here, so the only refusal is an overflow: beyond the cap anyway.
    Some(Duration::try_from_secs_f64(secs).map_or(ETA_CAP_SECS, |d| d.as_secs().min(ETA_CAP_SECS)))
}

/// A rate as whole units per second (rounded down, saturating): NaN, zero and
/// negative values are 0. Same `Duration` route as [`eta_secs`].
fn whole(rate: f64) -> u64 {
    if rate.is_nan() || rate <= 0.0 {
        return 0;
    }
    Duration::try_from_secs_f64(rate).map_or(u64::MAX, |d| d.as_secs())
}

/// The bar, `[=====>    ]`, filled in proportion to `done / total` (integer
/// arithmetic, so it never disagrees with the count by a rounding error).
fn bar(view: &StatusView<'_>, width: usize) -> String {
    let filled = if view.total == 0 {
        width
    } else {
        let part = u128::from(view.done.min(view.total)) * width as u128 / u128::from(view.total);
        usize::try_from(part).unwrap_or(width).min(width)
    };
    let mut out = String::with_capacity(width + 2);
    out.push('[');
    for i in 0..width {
        out.push(if i < filled {
            '='
        } else if i == filled {
            '>'
        } else {
            ' '
        });
    }
    out.push(']');
    out
}

fn count_text(view: &StatusView<'_>) -> String {
    match view.unit {
        Unit::Bytes => format!("{}/{}", human_size(view.done), human_size(view.total)),
        Unit::Items => format!("{}/{}", view.done, view.total),
    }
}

fn rate_text(view: &StatusView<'_>) -> String {
    match view.unit {
        // The report uses binary units, so the live rate does too.
        Unit::Bytes => format!("{}/s", human_size(whole(view.rate))),
        Unit::Items => format!("{:.0}/s", view.rate.max(0.0)),
    }
}

fn eta_text(view: &StatusView<'_>) -> String {
    match eta_secs(view.done, view.total, view.rate) {
        Some(secs) => format!("ETA {}", hms(secs)),
        None => "ETA --:--:--".to_string(),
    }
}

/// Which fields one level of detail shows.
#[derive(Clone, Copy)]
struct Plan {
    count: bool,
    rate: bool,
    eta: bool,
    hits: bool,
    bar: bool,
}

/// How much detail survives at each width, richest first. The bar is only
/// decoration, so it goes before any number does: the byte counts, rate, ETA
/// and live counter stay together down to about 80 columns. Then the byte
/// totals go, then the live counter, and the ETA outlives all of them.
const PLANS: [Plan; 7] = [
    Plan {
        count: true,
        rate: true,
        eta: true,
        hits: true,
        bar: true,
    },
    Plan {
        count: true,
        rate: true,
        eta: true,
        hits: true,
        bar: false,
    },
    Plan {
        count: false,
        rate: true,
        eta: true,
        hits: true,
        bar: false,
    },
    Plan {
        count: false,
        rate: true,
        eta: true,
        hits: false,
        bar: true,
    },
    Plan {
        count: false,
        rate: false,
        eta: true,
        hits: false,
        bar: true,
    },
    Plan {
        count: false,
        rate: false,
        eta: true,
        hits: false,
        bar: false,
    },
    Plan {
        count: false,
        rate: false,
        eta: false,
        hits: false,
        bar: false,
    },
];

fn compose(view: &StatusView<'_>, plan: Plan, limit: usize) -> Option<String> {
    let spin = SPINNER
        .get(view.spinner % SPINNER.len())
        .copied()
        .unwrap_or('|');
    let head = if view.stopping {
        format!("{spin} {} (stopping)", view.label)
    } else {
        format!("{spin} {}", view.label)
    };
    let pct = percent(view);
    let mut rest = format!(" {pct:5.1}%");
    let mut push = |field: String| {
        rest.push_str("  ");
        rest.push_str(&field);
    };
    if plan.count {
        push(count_text(view));
    }
    if plan.rate {
        push(rate_text(view));
    }
    if plan.eta {
        push(eta_text(view));
    }
    if let (true, Some((name, n))) = (plan.hits, view.hits) {
        push(format!("{name} {n}"));
    }
    let fixed = head.len() + rest.len();
    if plan.bar {
        // " [bar]" costs the bar plus a space; the brackets are inside `bar`.
        let room = limit.checked_sub(fixed + 3)?;
        let width = room.min(BAR_MAX);
        if width < BAR_MIN {
            return None;
        }
        return Some(format!("{head} {}{rest}", bar(view, width)));
    }
    (fixed <= limit).then(|| format!("{head}{rest}"))
}

/// Render the status line for a terminal `width` columns wide. The result is
/// at most `width - 1` characters so it never triggers an automatic wrap.
pub(crate) fn render_status(view: &StatusView<'_>, width: usize) -> String {
    let limit = width.saturating_sub(1).max(1);
    for plan in PLANS {
        if let Some(line) = compose(view, plan, limit) {
            return line;
        }
    }
    truncate_end(&format!("{:.1}%", percent(view)), limit)
}

/// Exponentially smoothed rate of a growing counter.
#[derive(Clone, Debug)]
pub(crate) struct RateEstimator {
    last_t: f64,
    last_done: u64,
    rate: f64,
    primed: bool,
}

/// Smoothing time constant in seconds: long enough to steady the ETA, short
/// enough to follow a change of terrain within a few seconds.
const TAU_SECS: f64 = 2.0;

/// Samples closer than this are merged into the next one.
const MIN_SAMPLE_SECS: f64 = 0.1;

impl RateEstimator {
    /// Start at time `t0` (seconds on any monotonic scale) with nothing done.
    pub(crate) fn new(t0: f64) -> Self {
        Self {
            last_t: t0,
            last_done: 0,
            rate: 0.0,
            primed: false,
        }
    }

    /// Feed the counter at time `t`; returns the smoothed rate.
    pub(crate) fn update(&mut self, t: f64, done: u64) -> f64 {
        let dt = t - self.last_t;
        if dt < MIN_SAMPLE_SECS {
            return self.rate;
        }
        let instant = done.saturating_sub(self.last_done) as f64 / dt;
        if self.primed {
            let alpha = 1.0 - (-dt / TAU_SECS).exp();
            self.rate += alpha * (instant - self.rate);
        } else if done > 0 {
            self.rate = instant;
            self.primed = true;
        }
        self.last_t = t;
        self.last_done = done;
        self.rate
    }

    /// The last smoothed rate.
    #[cfg(test)]
    pub(crate) fn rate(&self) -> f64 {
        self.rate
    }
}

#[cfg(test)]
#[allow(clippy::indexing_slicing, clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    fn view(unit: Unit, done: u64, total: u64, rate: f64) -> StatusView<'static> {
        StatusView {
            label: "Scanning",
            unit,
            done,
            total,
            rate,
            hits: Some(("candidates", 1204)),
            spinner: 1,
            stopping: false,
        }
    }

    #[test]
    fn the_full_line_has_every_field_on_a_wide_terminal() {
        let line = render_status(
            &view(Unit::Bytes, 1_503_238_553, 3_972_844_748, 641_000_000.0),
            140,
        );
        for needle in [
            "Scanning",
            "[",
            "%",
            "GiB",
            "MiB/s",
            "ETA 00:00:04",
            "candidates 1204",
        ] {
            assert!(line.contains(needle), "{needle:?} missing from {line:?}");
        }
        assert!(line.is_ascii(), "status lines are ASCII: {line:?}");
    }

    #[test]
    fn the_line_never_reaches_the_last_column() {
        for width in 1..160 {
            for stopping in [false, true] {
                let mut v = view(Unit::Bytes, 123_456_789, 987_654_321, 5_000_000.0);
                v.stopping = stopping;
                let line = render_status(&v, width);
                assert!(
                    line.chars().count() < width.max(2),
                    "width {width}: {} chars in {line:?}",
                    line.chars().count()
                );
                assert!(line.is_ascii());
            }
        }
    }

    #[test]
    fn fields_drop_out_in_priority_order_as_the_terminal_narrows() {
        let v = view(Unit::Items, 512, 1250, 38.0);
        let wide = render_status(&v, 120);
        let narrow = render_status(&v, 40);
        let tiny = render_status(&v, 14);
        assert!(wide.contains("candidates") && wide.contains("/s"), "{wide}");
        assert!(!narrow.contains("candidates"), "{narrow}");
        assert!(narrow.contains('%'), "{narrow}");
        assert!(tiny.contains('%'), "{tiny}");
    }

    #[test]
    fn an_80_column_terminal_keeps_every_number_and_drops_the_bar() {
        let v = view(Unit::Bytes, 1_503_238_553, 3_972_844_748, 641_000_000.0);
        let line = render_status(&v, 80);
        for needle in ["1.40 GiB/3.70 GiB", "%", "MiB/s", "ETA ", "candidates 1204"] {
            assert!(line.contains(needle), "{needle:?} missing from {line:?}");
        }
        assert!(
            !line.contains('['),
            "no room for a bar at 80 columns: {line:?}"
        );
        assert!(line.len() < 80, "{} chars: {line:?}", line.len());
        // Wider terminals get the bar back.
        assert!(render_status(&v, 110).contains('['));
    }

    #[test]
    fn percent_is_exact_at_the_ends_and_safe_for_empty_totals() {
        let start = render_status(&view(Unit::Bytes, 0, 100, 0.0), 100);
        assert!(start.contains("  0.0%"), "{start}");
        assert!(start.contains("ETA --:--:--"), "{start}");
        let end = render_status(&view(Unit::Bytes, 100, 100, 10.0), 100);
        assert!(end.contains("100.0%"), "{end}");
        assert!(end.contains("ETA 00:00:00"), "{end}");
        let empty = render_status(&view(Unit::Bytes, 0, 0, 0.0), 100);
        assert!(empty.contains("100.0%"), "{empty}");
        // done beyond total (a late credit) never exceeds 100 %.
        let over = render_status(&view(Unit::Bytes, 150, 100, 10.0), 100);
        assert!(over.contains("100.0%"), "{over}");
    }

    #[test]
    fn stopping_is_visible_even_on_a_narrow_line() {
        let mut v = view(Unit::Bytes, 10, 100, 1.0);
        v.stopping = true;
        assert!(render_status(&v, 100).contains("(stopping)"));
        assert!(render_status(&v, 50).contains("(stopping)"));
    }

    #[test]
    fn eta_is_exact_capped_and_absent_without_a_rate() {
        assert_eq!(eta_secs(0, 100, 10.0), Some(10));
        assert_eq!(eta_secs(95, 100, 10.0), Some(1), "rounds up");
        assert_eq!(eta_secs(100, 100, 0.0), Some(0));
        assert_eq!(eta_secs(1, 100, 0.0), None);
        assert_eq!(eta_secs(1, 100, f64::NAN), None);
        assert_eq!(eta_secs(0, u64::MAX, 1.0), Some(ETA_CAP_SECS));
    }

    #[test]
    fn a_rate_becomes_whole_units_without_wrapping() {
        assert_eq!(whole(12.9), 12, "rounds down");
        assert_eq!(whole(0.0), 0);
        assert_eq!(whole(-5.0), 0);
        assert_eq!(whole(f64::NAN), 0);
        assert_eq!(whole(1e30), u64::MAX, "saturates");
        assert_eq!(whole(f64::INFINITY), u64::MAX);
        assert_eq!(
            eta_secs(0, 100, f64::INFINITY),
            None,
            "an infinite rate is unusable, as before"
        );
        assert_eq!(
            eta_secs(1, 100, 1e-320),
            None,
            "a rate too small to divide by is unusable"
        );
    }

    #[test]
    fn the_bar_is_proportional_and_never_overflows() {
        let at = |done, total| bar(&view(Unit::Bytes, done, total, 1.0), 10);
        assert_eq!(at(0, 100), "[>         ]");
        assert_eq!(at(50, 100), "[=====>    ]");
        assert_eq!(at(99, 100), "[=========>]");
        assert_eq!(at(100, 100), "[==========]");
        assert_eq!(
            at(500, 100),
            "[==========]",
            "done beyond total fills the bar"
        );
        assert_eq!(
            at(0, 0),
            "[==========]",
            "an empty total reads as finished, like the percentage"
        );
        // Exact on huge counters: just under half is 4 cells, half is 5.
        assert_eq!(at(u64::MAX / 2, u64::MAX), "[====>     ]");
        assert_eq!(at(u64::MAX / 2 + 1, u64::MAX), "[=====>    ]");
    }

    #[test]
    fn the_rate_estimator_follows_a_steady_counter() {
        let mut est = RateEstimator::new(0.0);
        let mut done = 0u64;
        let mut t = 0.0;
        for _ in 0..100 {
            t += 0.1;
            done += 1_000_000; // 10 MB/s
            est.update(t, done);
        }
        let rate = est.rate();
        assert!((rate - 10_000_000.0).abs() < 100_000.0, "rate {rate}");
    }

    #[test]
    fn the_rate_estimator_adapts_and_ignores_too_frequent_samples() {
        let mut est = RateEstimator::new(0.0);
        assert_eq!(est.update(0.05, 100), 0.0, "sample too soon is ignored");
        est.update(1.0, 1_000);
        let mut t = 1.0;
        let mut done = 1_000u64;
        for _ in 0..80 {
            t += 0.1;
            done += 100; // slows to 1000/s
            est.update(t, done);
        }
        assert!(est.rate() < 1_500.0, "rate {}", est.rate());
        assert!(est.rate() > 900.0, "rate {}", est.rate());
        // a counter that does not move leaves a zero instant rate, not NaN
        let before = est.rate();
        est.update(t + 1.0, done);
        assert!(est.rate().is_finite() && est.rate() < before);
    }
}
