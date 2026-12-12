//! The start-up banner.
//!
//! The logo is a window carved out of a field of raw-data noise: the file is
//! cut out of the bytes around it. It is pure ASCII (identical in `cmd.exe`,
//! PowerShell and any Linux terminal), at most 8 lines of 60 columns, and
//! stored as raw string literals. It contains no colour: roles are attached at
//! render time and the stream strips them when colour is off.

use super::term::{display_width, truncate_end};
use std::ops::Range;

/// The logo, one raw string literal per row.
pub(crate) const LOGO: [&str; 6] = [
    r".:::..'......:..::.:..:.'..:::....:.:..':.::.....'::...::.",
    r"..:....:::.:'.:.:..:'::':....:.::.....::'.:::.:.'..''..:..",
    r":.':.  .-----------------------------------.  '..:::..::.:",
    r".:':.  |    C   A   R   V   E   X   //>    |  :::..:.:..:.",
    r":'.::  '-----------------------------------'  :::':.:::..:",
    r"':'..::.::::.:::::.:'.:...::.....::'..:::.:''':'.::::.:::.",
];

/// Rows of [`LOGO`] that contain the carved window.
const WINDOW_ROWS: Range<usize> = 2..5;

/// Columns of those rows that belong to the window frame and its text.
const WINDOW_COLUMNS: Range<usize> = 7..44;

/// One-line description shown under the logo.
pub(crate) const TAGLINE: &str = "forensic file carving with structural validation";

/// The one-line notice printed with the banner.
pub(crate) const DISCLAIMER: &str =
    "For authorized forensic and educational use only. Always work on a copy.";

/// What a piece of banner text is, so the renderer can colour it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Role {
    /// The raw-data texture around the window.
    Noise,
    /// The window frame and the name inside it.
    Window,
    /// Tool name and version.
    Title,
    /// The tagline.
    Tagline,
    /// The disclaimer.
    Notice,
}

/// A run of text with one role.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Span {
    pub(crate) role: Role,
    pub(crate) text: String,
}

/// One banner line made of spans.
pub(crate) type BannerLine = Vec<Span>;

fn span(role: Role, text: impl Into<String>) -> Span {
    Span {
        role,
        text: text.into(),
    }
}

fn logo_line(row: usize, text: &str) -> BannerLine {
    if !WINDOW_ROWS.contains(&row) {
        return vec![span(Role::Noise, text)];
    }
    let chars: Vec<char> = text.chars().collect();
    let part = |range: Range<usize>| -> String {
        chars
            .iter()
            .skip(range.start)
            .take(range.end.saturating_sub(range.start))
            .collect()
    };
    vec![
        span(Role::Noise, part(0..WINDOW_COLUMNS.start)),
        span(Role::Window, part(WINDOW_COLUMNS)),
        span(Role::Noise, part(WINDOW_COLUMNS.end..chars.len())),
    ]
}

/// The banner for a terminal `width` columns wide: the logo, the version and
/// tagline, and the disclaimer. A terminal narrower than the logo gets the
/// title line alone.
pub(crate) fn banner_lines(version: &str, width: usize) -> Vec<BannerLine> {
    let logo_width = LOGO.iter().map(|l| display_width(l)).max().unwrap_or(0);
    let limit = width.saturating_sub(1).max(1);
    let mut lines: Vec<BannerLine> = Vec::new();
    if width > logo_width {
        for (row, text) in LOGO.iter().enumerate() {
            lines.push(logo_line(row, text));
        }
    }
    let title = format!("CarveX v{version}");
    let rest = format!("  -  {TAGLINE}");
    lines.push(vec![
        span(Role::Title, truncate_end(&title, limit)),
        span(
            Role::Tagline,
            truncate_end(&rest, limit.saturating_sub(display_width(&title))),
        ),
    ]);
    lines.push(vec![span(Role::Notice, truncate_end(DISCLAIMER, limit))]);
    lines
}

#[cfg(test)]
#[allow(clippy::indexing_slicing, clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    fn flat(line: &BannerLine) -> String {
        line.iter().map(|s| s.text.as_str()).collect()
    }

    #[test]
    fn the_logo_obeys_the_size_and_charset_limits() {
        assert!(LOGO.len() <= 8, "at most 8 lines");
        for row in LOGO {
            assert!(row.chars().count() <= 60, "{row:?} is wider than 60");
            assert!(row.is_ascii(), "{row:?} is not pure ASCII");
            assert!(
                row.chars().all(|c| !c.is_control()),
                "{row:?} has a control character (colour belongs to the renderer)"
            );
        }
    }

    #[test]
    fn the_window_columns_frame_the_name() {
        let row = LOGO.get(3).unwrap();
        let window: String = row
            .chars()
            .skip(WINDOW_COLUMNS.start)
            .take(WINDOW_COLUMNS.end - WINDOW_COLUMNS.start)
            .collect();
        assert!(
            window.starts_with('|') && window.ends_with('|'),
            "{window:?}"
        );
        assert!(window.contains("C   A   R   V   E   X"), "{window:?}");
    }

    #[test]
    fn the_banner_has_logo_title_and_disclaimer() {
        let lines = banner_lines("1.2.3", 80);
        assert_eq!(lines.len(), LOGO.len() + 2);
        let text: Vec<String> = lines.iter().map(flat).collect();
        assert!(text.iter().any(|l| l.contains("CarveX v1.2.3")));
        assert!(text.iter().any(|l| l.contains("authorized forensic")));
        assert!(text.iter().all(|l| l.is_ascii() && l.chars().count() < 80));
        // splitting into roles never loses or reorders a character
        for (row, original) in LOGO.iter().enumerate() {
            assert_eq!(&text[row], original);
        }
    }

    #[test]
    fn a_narrow_terminal_gets_the_title_only() {
        for width in [20usize, 40, 58] {
            let lines = banner_lines("0.3.1", width);
            assert_eq!(lines.len(), 2, "width {width}");
            for line in &lines {
                assert!(flat(line).chars().count() < width, "{:?}", flat(line));
            }
        }
    }
}
