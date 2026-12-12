//! Terminal facts: colour policy, width, sanitising and truncation.
//!
//! The decisions are pure functions of their arguments; the process
//! environment is read by thin wrappers so the policy can be unit-tested
//! without touching global state.

use clap::ValueEnum;
use std::borrow::Cow;
use std::fmt::Write as _;

/// The `--color` argument.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum ColorMode {
    /// Colour when stderr is a terminal and the environment allows it.
    Auto,
    /// Colour even when the output is piped or redirected.
    Always,
    /// Plain text only.
    Never,
}

/// Everything the colour decision depends on.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ColorPolicy {
    pub(crate) mode: ColorMode,
    /// `--no-color`: wins over every other input.
    pub(crate) no_color_flag: bool,
    /// `NO_COLOR` is set to a non-empty value.
    pub(crate) no_color_env: bool,
    /// `CLICOLOR=0`.
    pub(crate) clicolor_off: bool,
    /// `TERM=dumb`.
    pub(crate) term_dumb: bool,
    /// The human stream (stderr) is a terminal.
    pub(crate) is_tty: bool,
}

impl ColorPolicy {
    /// Read the environment variables that influence colour.
    pub(crate) fn from_env(mode: ColorMode, no_color_flag: bool, is_tty: bool) -> Self {
        let no_color_env = std::env::var_os("NO_COLOR").is_some_and(|v| !v.is_empty());
        let clicolor_off = std::env::var_os("CLICOLOR").is_some_and(|v| v == "0");
        let term_dumb = std::env::var_os("TERM").is_some_and(|v| v == "dumb");
        Self {
            mode,
            no_color_flag,
            no_color_env,
            clicolor_off,
            term_dumb,
            is_tty,
        }
    }

    /// Whether styled output is wanted.
    ///
    /// Precedence: `--no-color`, then an explicit `--color always|never`
    /// (which therefore overrides `NO_COLOR`, as no-color.org allows for
    /// command-line flags), then the automatic rule: a terminal, no
    /// `NO_COLOR`, no `CLICOLOR=0`, no `TERM=dumb`.
    pub(crate) fn enabled(&self) -> bool {
        if self.no_color_flag {
            return false;
        }
        match self.mode {
            ColorMode::Never => false,
            ColorMode::Always => true,
            ColorMode::Auto => {
                self.is_tty && !self.no_color_env && !self.clicolor_off && !self.term_dumb
            }
        }
    }
}

/// Width assumed when nothing can be measured.
pub(crate) const DEFAULT_WIDTH: usize = 80;

/// Columns of the terminal behind stderr: the console API, then `COLUMNS`,
/// then 80. Read before every redraw so a resize is followed.
pub(crate) fn terminal_width() -> usize {
    let measured = terminal_size::terminal_size_of(std::io::stderr())
        .map(|(width, _)| usize::from(width.0))
        .filter(|width| *width > 0);
    measured
        .or_else(|| {
            std::env::var("COLUMNS")
                .ok()
                .and_then(|value| value.trim().parse::<usize>().ok())
                .filter(|width| *width > 0)
        })
        .unwrap_or(DEFAULT_WIDTH)
}

/// Replace control characters (ESC, C1, NUL, ...) so text that came from an
/// image, a file name or an argument can never drive the terminal. A tab
/// becomes one space; every other control character becomes `\xNN`.
pub(crate) fn sanitize(text: &str) -> Cow<'_, str> {
    if !text.chars().any(char::is_control) {
        return Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len() + 8);
    for c in text.chars() {
        match c {
            '\t' => out.push(' '),
            c if c.is_control() => {
                let _ = write!(out, "\\x{:02x}", u32::from(c));
            }
            c => out.push(c),
        }
    }
    Cow::Owned(out)
}

/// Conservative display width: ASCII is one column, everything else is
/// counted as two so wide (CJK) text can never overflow a truncated line.
pub(crate) fn display_width(text: &str) -> usize {
    text.chars().map(|c| if c.is_ascii() { 1 } else { 2 }).sum()
}

/// Cut `text` to at most `max` columns, keeping the head and ending with
/// `...`. Text that already fits is returned unchanged.
pub(crate) fn truncate_end(text: &str, max: usize) -> String {
    if display_width(text) <= max {
        return text.to_string();
    }
    if max <= 3 {
        return text.chars().take(max).collect();
    }
    let budget = max - 3;
    let mut out = String::new();
    let mut used = 0;
    for c in text.chars() {
        let w = if c.is_ascii() { 1 } else { 2 };
        if used + w > budget {
            break;
        }
        out.push(c);
        used += w;
    }
    out.push_str("...");
    out
}

/// Greedy word wrap to `limit` columns. A word longer than a line is cut with
/// `...`; an empty text gives no lines.
pub(crate) fn wrap_words(text: &str, limit: usize) -> Vec<String> {
    let limit = limit.max(4);
    let mut lines: Vec<String> = Vec::new();
    let mut line = String::new();
    for word in text.split_whitespace() {
        let word = truncate_end(word, limit);
        if !line.is_empty() && line.len() + 1 + word.len() > limit {
            lines.push(std::mem::take(&mut line));
        }
        if !line.is_empty() {
            line.push(' ');
        }
        line.push_str(&word);
    }
    if !line.is_empty() {
        lines.push(line);
    }
    lines
}

/// Cut `text` to at most `max` columns by replacing the middle with `...`,
/// keeping the start and the end (a path keeps its root and its file name).
pub(crate) fn truncate_middle(text: &str, max: usize) -> String {
    if display_width(text) <= max {
        return text.to_string();
    }
    if max <= 5 {
        return truncate_end(text, max);
    }
    let budget = max - 3;
    let head_budget = budget / 3;
    let tail_budget = budget - head_budget;
    let mut head = String::new();
    let mut used = 0;
    for c in text.chars() {
        let w = if c.is_ascii() { 1 } else { 2 };
        if used + w > head_budget {
            break;
        }
        head.push(c);
        used += w;
    }
    let mut tail: Vec<char> = Vec::new();
    let mut used = 0;
    for c in text.chars().rev() {
        let w = if c.is_ascii() { 1 } else { 2 };
        if used + w > tail_budget {
            break;
        }
        tail.push(c);
        used += w;
    }
    tail.reverse();
    let mut out = head;
    out.push_str("...");
    out.extend(tail);
    out
}

/// `HH:MM:SS` of a Unix time (UTC).
pub(crate) fn clock(unix: u64) -> String {
    let secs = unix % 86_400;
    format!(
        "{:02}:{:02}:{:02}",
        secs / 3600,
        (secs % 3600) / 60,
        secs % 60
    )
}

/// `YYYY-MM-DD HH:MM:SS UTC` of a Unix time.
pub(crate) fn date_time(unix: u64) -> String {
    let iso = crate::util::iso8601_utc(unix);
    // `2026-12-12T10:15:03Z` -> `2026-12-12 10:15:03 UTC`
    format!("{} UTC", iso.trim_end_matches('Z').replace('T', " "))
}

/// `YYYY-MM-DD` of a Unix time (UTC).
pub(crate) fn date(unix: u64) -> String {
    crate::util::iso8601_utc(unix)
        .split('T')
        .next()
        .unwrap_or_default()
        .to_string()
}

/// `HH:MM:SS` of a duration in seconds (hours may exceed 24).
pub(crate) fn hms(secs: u64) -> String {
    format!(
        "{:02}:{:02}:{:02}",
        secs / 3600,
        (secs % 3600) / 60,
        secs % 60
    )
}

#[cfg(test)]
#[allow(clippy::indexing_slicing, clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    fn policy(mode: ColorMode) -> ColorPolicy {
        ColorPolicy {
            mode,
            no_color_flag: false,
            no_color_env: false,
            clicolor_off: false,
            term_dumb: false,
            is_tty: true,
        }
    }

    #[test]
    fn auto_colours_a_terminal_only() {
        assert!(policy(ColorMode::Auto).enabled());
        let piped = ColorPolicy {
            is_tty: false,
            ..policy(ColorMode::Auto)
        };
        assert!(!piped.enabled(), "a pipe gets no colour");
    }

    #[test]
    fn the_environment_turns_automatic_colour_off() {
        for tweak in [
            |p: &mut ColorPolicy| p.no_color_env = true,
            |p: &mut ColorPolicy| p.clicolor_off = true,
            |p: &mut ColorPolicy| p.term_dumb = true,
        ] {
            let mut p = policy(ColorMode::Auto);
            tweak(&mut p);
            assert!(!p.enabled());
        }
    }

    #[test]
    fn an_explicit_flag_overrides_the_environment_but_no_color_wins() {
        let mut always = policy(ColorMode::Always);
        always.no_color_env = true;
        always.is_tty = false;
        assert!(
            always.enabled(),
            "--color always overrides NO_COLOR and a pipe"
        );

        let mut never = policy(ColorMode::Never);
        never.is_tty = true;
        assert!(!never.enabled());

        let mut flag = policy(ColorMode::Always);
        flag.no_color_flag = true;
        assert!(!flag.enabled(), "--no-color wins over --color always");
    }

    #[test]
    fn sanitize_neutralises_escape_sequences() {
        assert_eq!(sanitize("plain text"), "plain text");
        assert_eq!(sanitize("a\u{1b}[31mred"), "a\\x1b[31mred");
        assert_eq!(sanitize("tab\there"), "tab here");
        assert_eq!(sanitize("c1\u{9b}x"), "c1\\x9bx");
        assert_eq!(sanitize("bell\u{7}"), "bell\\x07");
        assert!(matches!(sanitize("fine"), Cow::Borrowed(_)));
    }

    #[test]
    fn truncation_never_exceeds_the_limit() {
        let path = "/very/long/path/to/some/evidence/disk-image-0001.dd";
        for max in [1usize, 3, 5, 8, 20, 30, 51, 80] {
            for cut in [truncate_end(path, max), truncate_middle(path, max)] {
                assert!(display_width(&cut) <= max, "{cut:?} for {max}");
            }
        }
        assert_eq!(truncate_end("short", 10), "short");
        assert_eq!(truncate_middle("short", 10), "short");
        let middle = truncate_middle(path, 24);
        assert!(middle.starts_with("/very"), "{middle}");
        assert!(middle.ends_with("0001.dd"), "{middle}");
        assert!(middle.contains("..."), "{middle}");
    }

    #[test]
    fn wrapping_breaks_at_spaces_and_never_exceeds_the_limit() {
        let lines = wrap_words("structure intact, content not checked", 20);
        assert_eq!(lines, vec!["structure intact,", "content not checked"]);
        for limit in 4..40 {
            for line in wrap_words("one two three four five six seven eight nine ten", limit) {
                assert!(line.len() <= limit, "{limit}: {line:?}");
            }
        }
        assert_eq!(wrap_words("", 10), Vec::<String>::new());
        let long = wrap_words("abcdefghijklmnopqrstuvwxyz", 10);
        assert_eq!(
            long,
            vec!["abcdefg..."],
            "an over-long word is cut, not split"
        );
    }

    #[test]
    fn wide_text_is_counted_conservatively() {
        let wide = "\u{4f60}\u{597d}\u{4e16}\u{754c}\u{4f60}\u{597d}";
        assert_eq!(display_width(wide), 12);
        for max in 4..14 {
            assert!(display_width(&truncate_end(wide, max)) <= max);
            assert!(display_width(&truncate_middle(wide, max)) <= max);
        }
    }

    #[test]
    fn clock_and_date_helpers_format_utc() {
        // 2026-12-12 10:15:03 UTC
        let t = 1_797_070_503;
        assert_eq!(clock(t), "10:15:03");
        assert_eq!(date(t), "2026-12-12");
        assert_eq!(date_time(t), "2026-12-12 10:15:03 UTC");
        assert_eq!(hms(3_725), "01:02:05");
        assert_eq!(hms(100 * 3600), "100:00:00");
    }
}
