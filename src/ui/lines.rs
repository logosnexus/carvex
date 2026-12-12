//! Pure builders for every styled line the UI prints.
//!
//! Each function appends to a `String`. Styles are emitted as ANSI sequences
//! unconditionally; the output stream (`anstream`) strips them when colour is
//! off, so there is exactly one code path for coloured and plain output and
//! the log file is guaranteed to contain no escape sequences.

use super::banner::{self, Role};
use super::table::{self, LineKind, TypeRow};
use super::term::{self, sanitize, truncate_middle};
use super::{Finding, Level};
use crate::util::human_size;
use anstyle::{AnsiColor, Style};
use std::fmt::Write as _;

/// Width of the rules above and below a block.
const RULE_WIDTH: usize = 60;

fn fg(color: AnsiColor) -> Style {
    Style::new().fg_color(Some(color.into()))
}

fn dim() -> Style {
    Style::new().dimmed()
}

fn bold() -> Style {
    Style::new().bold()
}

/// Style of the `[x]` tag of a log level.
fn tag_style(level: Level) -> Style {
    match level {
        Level::Info => fg(AnsiColor::BrightBlue).bold(),
        Level::Success => fg(AnsiColor::BrightGreen).bold(),
        Level::Negative => fg(AnsiColor::Red).dimmed(),
        Level::Warn => fg(AnsiColor::Yellow).bold(),
        Level::Error => fg(AnsiColor::BrightRed).bold(),
        Level::Debug => fg(AnsiColor::Magenta).dimmed(),
    }
}

/// Style of a validity class in a finding line.
fn validity_style(validity: &str) -> Style {
    match validity {
        "verified" => fg(AnsiColor::Green),
        "suspect" => fg(AnsiColor::Red),
        "partial" => fg(AnsiColor::Yellow),
        "repaired" => fg(AnsiColor::Cyan),
        _ => Style::new(),
    }
}

fn banner_style(role: Role) -> Style {
    match role {
        Role::Noise => fg(AnsiColor::Cyan).dimmed(),
        Role::Window => fg(AnsiColor::BrightCyan).bold(),
        Role::Title => fg(AnsiColor::BrightWhite).bold(),
        Role::Tagline => dim(),
        Role::Notice => fg(AnsiColor::Yellow),
    }
}

/// Append `text` wrapped in `style`.
fn styled(out: &mut String, style: Style, text: &str) {
    let _ = write!(out, "{}{text}{}", style.render(), style.render_reset());
}

impl Level {
    /// The bracketed tag printed in front of a log line.
    pub(crate) fn tag(self) -> &'static str {
        match self {
            Level::Info => "[*]",
            Level::Success => "[+]",
            Level::Negative => "[-]",
            Level::Warn => "[!]",
            Level::Error => "[ERROR]",
            Level::Debug => "[DEBUG]",
        }
    }
}

/// `[HH:MM:SS] [*] message`, one line per line of `text`.
pub(super) fn log_line(level: Level, unix: u64, text: &str, out: &mut String) {
    let stamp = format!("[{}]", term::clock(unix));
    let mut any = false;
    for line in text.lines() {
        any = true;
        styled(out, dim(), &stamp);
        out.push(' ');
        styled(out, tag_style(level), level.tag());
        out.push(' ');
        out.push_str(&sanitize(line));
        out.push('\n');
    }
    if !any {
        styled(out, dim(), &stamp);
        out.push(' ');
        styled(out, tag_style(level), level.tag());
        out.push('\n');
    }
}

/// Columns taken by a finding line before its file name.
const FINDING_FIXED: usize = 4 + 4 + 2 + 24 + 2 + 9 + 2 + 10 + 2;

/// The same without the decimal offset, for terminals too narrow for it.
const FINDING_FIXED_COMPACT: usize = 4 + 4 + 2 + 10 + 2 + 9 + 2 + 10 + 2;

/// The shortest name worth showing next to the decimal offset; on a narrower
/// terminal the decimal offset (which the hex offset repeats) is dropped.
const FINDING_MIN_NAME: usize = 18;

/// `[+] JPEG  0x0000a000 (40960)  12.3 KiB  structural  00001_jpg_....jpg`.
///
/// Findings carry no timestamp: the line starts with `[+] ` in column 0 and
/// there is exactly one per published file. With `max_width` the file name is
/// shortened in the middle so the line does not wrap (the decimal offset is
/// dropped first on a narrow terminal); without it (a pipe or a log file) the
/// line is complete.
pub(super) fn finding_line(f: &Finding, max_width: Option<usize>, out: &mut String) {
    let kind = sanitize(&f.kind);
    let size = human_size(f.size);
    let validity = sanitize(&f.validity);
    let path = sanitize(&f.path);
    let compact = max_width.is_some_and(|w| w.saturating_sub(1) < FINDING_FIXED + FINDING_MIN_NAME);
    let offset = if compact {
        format!("0x{:08x}", f.offset)
    } else {
        format!("0x{:08x} ({})", f.offset, f.offset)
    };
    let name = match max_width {
        Some(width) => {
            let fixed = if compact {
                FINDING_FIXED_COMPACT
            } else {
                FINDING_FIXED
            };
            let room = width.saturating_sub(1).saturating_sub(fixed).max(12);
            truncate_middle(&path, room)
        }
        None => path.into_owned(),
    };
    let offset_width = if compact { 10 } else { 24 };
    styled(out, tag_style(Level::Success), "[+]");
    out.push(' ');
    styled(out, bold(), &format!("{kind:<4}"));
    out.push_str("  ");
    styled(
        out,
        fg(AnsiColor::Cyan),
        &format!("{offset:<offset_width$}"),
    );
    out.push_str("  ");
    out.push_str(&format!("{size:>9}"));
    out.push_str("  ");
    styled(out, validity_style(&validity), &format!("{validity:<10}"));
    out.push_str("  ");
    out.push_str(&name);
    out.push('\n');
}

fn rule(title: &str, out: &mut String) {
    let head = format!("-- {title} ");
    let fill = RULE_WIDTH.saturating_sub(head.chars().count());
    styled(out, dim(), &format!("{head}{}", "-".repeat(fill)));
    out.push('\n');
}

/// An aligned key/value block between two rules. `value_max` shortens values
/// in the middle (terminals only).
pub(super) fn block(
    title: &str,
    rows: &[(String, String)],
    value_max: Option<usize>,
    out: &mut String,
) {
    let key_width = rows
        .iter()
        .map(|(k, _)| k.chars().count())
        .max()
        .unwrap_or(0);
    rule(title, out);
    for (key, value) in rows {
        let value = sanitize(value);
        let value = match value_max {
            Some(max) => {
                let room = max.saturating_sub(key_width + 5).max(10);
                truncate_middle(&value, room)
            }
            None => value.into_owned(),
        };
        out.push_str("  ");
        styled(out, bold(), &format!("{:<key_width$}", sanitize(key)));
        out.push_str(" : ");
        out.push_str(&value);
        out.push('\n');
    }
    styled(out, dim(), &"-".repeat(RULE_WIDTH));
    out.push('\n');
}

/// The results table with its legend.
pub(super) fn table_block(rows: &[TypeRow], width: usize, out: &mut String) {
    rule("Results", out);
    for line in table::render_table(rows, width) {
        let style = match line.kind {
            LineKind::Border => dim(),
            LineKind::Header | LineKind::Total => bold(),
            LineKind::Row => Style::new(),
        };
        styled(out, style, &line.text);
        out.push('\n');
    }
    for line in table::legend_for(width) {
        out.push_str("  ");
        styled(out, dim(), &line);
        out.push('\n');
    }
}

/// The logo, version, tagline and disclaimer followed by a blank line.
pub(super) fn banner_block(version: &str, width: usize, out: &mut String) {
    for line in banner::banner_lines(version, width) {
        for span in line {
            styled(out, banner_style(span.role), &span.text);
        }
        out.push('\n');
    }
    out.push('\n');
}

/// `hint: ...` aligned under the message of the line above it.
pub(super) fn hint_line(text: &str, out: &mut String) {
    // "[HH:MM:SS] " is 11 columns.
    out.push_str("           ");
    styled(out, fg(AnsiColor::BrightCyan).bold(), "hint:");
    out.push(' ');
    out.push_str(&sanitize(text));
    out.push('\n');
}

/// `[*] ending @ 10:18:44 UTC /2026-12-12/`.
pub(super) fn ending_line(unix: u64, out: &mut String) {
    styled(out, tag_style(Level::Info), "[*]");
    let _ = writeln!(
        out,
        " ending @ {} UTC /{}/",
        term::clock(unix),
        term::date(unix)
    );
}

#[cfg(test)]
#[allow(clippy::indexing_slicing, clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    fn plain(text: &str) -> String {
        anstream::adapter::strip_str(text).to_string()
    }

    fn finding() -> Finding {
        Finding {
            kind: "JPEG".into(),
            offset: 0xa000,
            size: 12_595,
            validity: "structural".into(),
            path: "00001_jpg_000000000000a000.jpg".into(),
        }
    }

    #[test]
    fn a_log_line_is_stamped_tagged_and_sanitised() {
        let mut out = String::new();
        log_line(Level::Warn, 1_797_070_503, "bad \u{1b}[31mthing", &mut out);
        assert_eq!(
            plain(&out),
            "[10:15:03] [!] bad \\x1b[31mthing\n",
            "escape bytes in a message never reach the terminal"
        );
        assert!(out.contains("\u{1b}["), "styled output carries colour");
    }

    #[test]
    fn multi_line_messages_repeat_the_prefix() {
        let mut out = String::new();
        log_line(Level::Info, 0, "first\nsecond", &mut out);
        assert_eq!(plain(&out), "[00:00:00] [*] first\n[00:00:00] [*] second\n");
        let mut empty = String::new();
        log_line(Level::Error, 0, "", &mut empty);
        assert_eq!(plain(&empty), "[00:00:00] [ERROR]\n");
    }

    #[test]
    fn every_level_has_its_documented_tag() {
        let tags: Vec<&str> = [
            Level::Info,
            Level::Success,
            Level::Negative,
            Level::Warn,
            Level::Error,
            Level::Debug,
        ]
        .iter()
        .map(|l| l.tag())
        .collect();
        assert_eq!(tags, ["[*]", "[+]", "[-]", "[!]", "[ERROR]", "[DEBUG]"]);
    }

    #[test]
    fn a_finding_line_starts_with_the_tag_and_has_no_timestamp() {
        let mut out = String::new();
        finding_line(&finding(), None, &mut out);
        let text = plain(&out);
        assert!(text.starts_with("[+] JPEG  0x0000a000 (40960)"), "{text}");
        assert!(text.contains("12.3 KiB"), "{text}");
        assert!(text.contains("structural"), "{text}");
        assert!(
            text.trim_end().ends_with("00001_jpg_000000000000a000.jpg"),
            "{text}"
        );
        assert_eq!(text.matches('\n').count(), 1);
    }

    #[test]
    fn a_finding_line_shortens_only_the_name_and_only_with_a_width() {
        let mut long = finding();
        long.path = format!("part1/{}.jpg", "x".repeat(80));
        let mut wide = String::new();
        finding_line(&long, None, &mut wide);
        assert!(
            plain(&wide).contains(&"x".repeat(80)),
            "a pipe gets the whole name"
        );
        for width in [60usize, 80, 120] {
            let mut cut = String::new();
            finding_line(&long, Some(width), &mut cut);
            let text = plain(&cut);
            let line = text.trim_end_matches('\n');
            assert!(line.chars().count() < width, "{width}: {line}");
            assert!(line.contains("..."), "{line}");
            assert!(line.starts_with("[+] JPEG"), "{line}");
        }
    }

    #[test]
    fn a_narrow_finding_line_drops_the_decimal_offset_and_keeps_the_hex_one() {
        let mut out = String::new();
        finding_line(&finding(), Some(60), &mut out);
        let text = plain(&out);
        assert!(text.starts_with("[+] JPEG  0x0000a000  "), "{text}");
        assert!(!text.contains("(40960)"), "{text}");
        let mut roomy = String::new();
        finding_line(&finding(), Some(100), &mut roomy);
        assert!(
            plain(&roomy).contains("0x0000a000 (40960)"),
            "{}",
            plain(&roomy)
        );
        // The log file and pipes always get the complete line.
        let mut full = String::new();
        finding_line(&finding(), None, &mut full);
        assert!(plain(&full).contains("(40960)"));
    }

    #[test]
    fn a_block_aligns_its_keys() {
        let rows = vec![
            ("Input".to_string(), "disk.img".to_string()),
            ("Output dir".to_string(), "/cases/out".to_string()),
        ];
        let mut out = String::new();
        block("Run configuration", &rows, None, &mut out);
        let text = plain(&out);
        let lines: Vec<&str> = text.lines().collect();
        assert!(lines[0].starts_with("-- Run configuration -"), "{text}");
        assert_eq!(lines[1], "  Input      : disk.img");
        assert_eq!(lines[2], "  Output dir : /cases/out");
        assert!(lines[3].chars().all(|c| c == '-'));
        assert!(lines.iter().all(|l| l.chars().count() <= RULE_WIDTH));
    }

    #[test]
    fn long_values_are_shortened_on_a_terminal_only() {
        let long = format!("/evidence/{}/disk.img", "case".repeat(30));
        let rows = vec![("Input".to_string(), long.clone())];
        let mut tty = String::new();
        block("Run configuration", &rows, Some(79), &mut tty);
        assert!(plain(&tty).lines().nth(1).unwrap().chars().count() <= 79);
        assert!(plain(&tty).contains("..."));
        let mut piped = String::new();
        block("Run configuration", &rows, None, &mut piped);
        assert!(plain(&piped).contains(&long));
    }

    #[test]
    fn the_table_block_is_framed_and_ends_with_the_legend() {
        let rows = vec![TypeRow {
            kind: "PNG".into(),
            files: 2,
            structural: 2,
            bytes: 2048,
            ..TypeRow::default()
        }];
        let mut out = String::new();
        table_block(&rows, 80, &mut out);
        let text = plain(&out);
        assert!(text.starts_with("-- Results -"), "{text}");
        assert!(text.contains("| PNG"), "{text}");
        assert!(text.contains("content not checked"), "{text}");
        assert!(!text.contains("COMPLETE"));
        assert!(text.lines().all(|l| l.chars().count() < 80), "{text}");
    }

    #[test]
    fn a_hint_sits_under_the_message() {
        let mut out = String::new();
        hint_line("try --force", &mut out);
        assert_eq!(plain(&out), "           hint: try --force\n");
    }

    #[test]
    fn the_ending_line_names_the_time_and_date_in_utc() {
        let mut out = String::new();
        ending_line(1_797_070_503, &mut out);
        assert_eq!(plain(&out), "[*] ending @ 10:15:03 UTC /2026-12-12/\n");
    }

    #[test]
    fn the_banner_block_ends_with_a_blank_line() {
        let mut out = String::new();
        banner_block("0.3.1", 80, &mut out);
        let text = plain(&out);
        assert!(text.ends_with("\n\n"), "{text:?}");
        assert!(text.contains("CarveX v0.3.1"));
    }
}
