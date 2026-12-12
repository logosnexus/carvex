//! The results table: one row per file type, one column per validity class.
//!
//! The five validity classes are kept apart on purpose. Collapsing them into
//! "validated / corrupted" would call structurally checked output validated;
//! only `VERIFIED` means a deep validator proved the content.

use super::term::{truncate_end, wrap_words};
use crate::util::human_size;

/// One row of the results table: the files carved for one type.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TypeRow {
    /// Type label such as `JPEG`.
    pub kind: String,
    /// Files carved.
    pub files: usize,
    /// Files whose content a deep validator proved.
    pub verified: usize,
    /// Files whose structure is intact but whose content was not checked.
    pub structural: usize,
    /// Files whose integrity check failed.
    pub suspect: usize,
    /// Salvaged prefixes of truncated files.
    pub partial: usize,
    /// Files repaired and revalidated.
    pub repaired: usize,
    /// Total size of the files in bytes.
    pub bytes: u64,
}

/// What a table line is, so the renderer can style it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LineKind {
    Border,
    Header,
    Row,
    Total,
}

/// One rendered line of the table (no trailing newline).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct TableLine {
    pub(crate) kind: LineKind,
    pub(crate) text: String,
}

const HEADERS: [&str; 8] = [
    "TYPE", "FILES", "VERIFIED", "STRUCT", "SUSPECT", "PARTIAL", "REPAIRED", "SIZE",
];

fn cells(row: &TypeRow) -> [String; 8] {
    [
        row.kind.clone(),
        row.files.to_string(),
        row.verified.to_string(),
        row.structural.to_string(),
        row.suspect.to_string(),
        row.partial.to_string(),
        row.repaired.to_string(),
        human_size(row.bytes),
    ]
}

fn total_row(rows: &[TypeRow]) -> TypeRow {
    let mut total = TypeRow {
        kind: "ALL".to_string(),
        ..TypeRow::default()
    };
    for row in rows {
        total.files += row.files;
        total.verified += row.verified;
        total.structural += row.structural;
        total.suspect += row.suspect;
        total.partial += row.partial;
        total.repaired += row.repaired;
        total.bytes = total.bytes.saturating_add(row.bytes);
    }
    total
}

fn pad(cell: &str, width: usize, left: bool) -> String {
    if left {
        format!("{cell:<width$}")
    } else {
        format!("{cell:>width$}")
    }
}

fn line_of(cells: &[String], widths: &[usize], bordered: bool) -> String {
    let (edge, sep) = if bordered {
        ("| ", " | ")
    } else {
        ("  ", "  ")
    };
    let end = if bordered { " |" } else { "" };
    let body: Vec<String> = cells
        .iter()
        .zip(widths)
        .enumerate()
        .map(|(i, (cell, w))| pad(cell, *w, i == 0))
        .collect();
    format!("{edge}{}{end}", body.join(sep))
}

fn border(widths: &[usize], bordered: bool) -> String {
    if bordered {
        let parts: Vec<String> = widths.iter().map(|w| "-".repeat(w + 2)).collect();
        format!("+{}+", parts.join("+"))
    } else {
        let parts: Vec<String> = widths.iter().map(|w| "-".repeat(*w)).collect();
        format!("  {}", parts.join("  "))
    }
}

/// The validity classes of `row` that are not zero, as `name count` words.
fn class_words(row: &TypeRow) -> Vec<String> {
    [
        ("verified", row.verified),
        ("structural", row.structural),
        ("suspect", row.suspect),
        ("partial", row.partial),
        ("repaired", row.repaired),
    ]
    .iter()
    .filter(|(_, n)| *n > 0)
    .map(|(name, n)| format!("{name} {n}"))
    .collect()
}

/// A heading line per type and, beneath it, its non-zero validity classes
/// wrapped to the width: nothing is cut off however narrow the terminal is.
fn vertical(rows: &[TypeRow], width: usize) -> Vec<TableLine> {
    let limit = width.saturating_sub(1).max(1);
    let total = total_row(rows);
    let all: Vec<(&TypeRow, LineKind)> = rows
        .iter()
        .map(|row| (row, LineKind::Row))
        .chain((rows.len() > 1).then_some((&total, LineKind::Total)))
        .collect();
    let mut lines = Vec::new();
    for (row, kind) in all {
        lines.push(TableLine {
            kind,
            text: truncate_end(
                &format!(
                    "{}: {} file(s), {}",
                    row.kind,
                    row.files,
                    human_size(row.bytes)
                ),
                limit,
            ),
        });
        let mut line = String::from(" ");
        for word in class_words(row) {
            let sep = if line.len() > 1 { "," } else { "" };
            if line.len() + sep.len() + 1 + word.len() > limit && line.len() > 1 {
                lines.push(TableLine {
                    kind: LineKind::Row,
                    text: line,
                });
                line = String::from(" ");
            }
            let sep = if line.len() > 1 { "," } else { "" };
            line.push_str(sep);
            line.push(' ');
            line.push_str(&word);
        }
        if line.len() > 1 {
            lines.push(TableLine {
                kind: LineKind::Row,
                text: truncate_end(&line, limit),
            });
        }
    }
    lines
}

/// Render the table for a terminal `width` columns wide: boxed when it fits,
/// plain columns when it only fits without the frame, one line per type when
/// even that is too wide. Ends with an `ALL` row when there are several rows.
pub(crate) fn render_table(rows: &[TypeRow], width: usize) -> Vec<TableLine> {
    let total = total_row(rows);
    let mut body: Vec<[String; 8]> = rows.iter().map(cells).collect();
    let with_total = rows.len() > 1;
    if with_total {
        body.push(cells(&total));
    }
    let mut widths: Vec<usize> = HEADERS.iter().map(|h| h.len()).collect();
    for row in &body {
        for (w, cell) in widths.iter_mut().zip(row) {
            *w = (*w).max(cell.chars().count());
        }
    }
    let cols = widths.len();
    let sum: usize = widths.iter().sum();
    let boxed_width = sum + 3 * cols + 1;
    let plain_width = sum + 2 * cols + 2;
    let bordered = if boxed_width < width {
        true
    } else if plain_width < width {
        false
    } else {
        return vertical(rows, width);
    };
    let header: Vec<String> = HEADERS.iter().map(|h| (*h).to_string()).collect();
    let mut lines = Vec::new();
    let mut push = |kind, text| lines.push(TableLine { kind, text });
    if bordered {
        push(LineKind::Border, border(&widths, true));
    }
    push(LineKind::Header, line_of(&header, &widths, bordered));
    push(LineKind::Border, border(&widths, bordered));
    let data = if with_total {
        body.len() - 1
    } else {
        body.len()
    };
    for (i, row) in body.iter().enumerate() {
        if with_total && i == data {
            push(LineKind::Border, border(&widths, bordered));
            push(LineKind::Total, line_of(row, &widths, bordered));
        } else {
            push(LineKind::Row, line_of(row, &widths, bordered));
        }
    }
    if bordered {
        push(LineKind::Border, border(&widths, true));
    }
    lines
}

/// The key to the validity columns. It keeps the project rule that a
/// structural result is never described as checked content.
pub(crate) fn legend() -> [&'static str; 3] {
    [
        "VERIFIED = content checked | STRUCT = structure intact, content not checked",
        "SUSPECT  = integrity check failed | PARTIAL = salvaged prefix",
        "REPAIRED = repaired and revalidated",
    ]
}

/// The same key, one definition per line when the three-line form is wider
/// than `width` (every line, with its two-space indent, stays inside it).
pub(crate) fn legend_for(width: usize) -> Vec<String> {
    let limit = width.saturating_sub(3);
    if legend().iter().all(|line| line.len() <= limit) {
        return legend().iter().map(|line| (*line).to_string()).collect();
    }
    const CLASSES: [(&str, &str); 5] = [
        ("VERIFIED", "content checked"),
        ("STRUCT", "structure intact, content not checked"),
        ("SUSPECT", "integrity check failed"),
        ("PARTIAL", "salvaged prefix"),
        ("REPAIRED", "repaired and revalidated"),
    ];
    let mut lines = Vec::new();
    for (name, text) in CLASSES {
        let prefix = format!("{name:<8} = ");
        let room = limit.saturating_sub(prefix.len()).max(8);
        for (i, part) in wrap_words(text, room).into_iter().enumerate() {
            if i == 0 {
                lines.push(format!("{prefix}{part}"));
            } else {
                lines.push(format!("{}{part}", " ".repeat(prefix.len())));
            }
        }
    }
    lines
}

#[cfg(test)]
#[allow(clippy::indexing_slicing, clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    fn sample() -> Vec<TypeRow> {
        vec![
            TypeRow {
                kind: "JPEG".into(),
                files: 3,
                verified: 0,
                structural: 3,
                bytes: 25_700,
                ..TypeRow::default()
            },
            TypeRow {
                kind: "PDF".into(),
                files: 2,
                verified: 1,
                suspect: 1,
                bytes: 1_048_576,
                ..TypeRow::default()
            },
        ]
    }

    #[test]
    fn a_boxed_table_has_equal_width_lines_and_a_total() {
        let lines = render_table(&sample(), 100);
        let w = lines[0].text.chars().count();
        assert!(
            lines.iter().all(|l| l.text.chars().count() == w),
            "{lines:#?}"
        );
        assert!(lines[0].text.starts_with('+') && lines[0].text.ends_with('+'));
        assert_eq!(lines[1].kind, LineKind::Header);
        let total = lines.iter().find(|l| l.kind == LineKind::Total).unwrap();
        assert!(total.text.contains("ALL"), "{}", total.text);
        assert!(
            total.text.contains("| 5 |") || total.text.contains(" 5 "),
            "{}",
            total.text
        );
        assert!(total.text.contains("1.02 MiB") || total.text.contains("MiB"));
        assert!(lines.iter().all(|l| l.text.is_ascii()));
    }

    #[test]
    fn the_default_terminal_width_fits_a_boxed_table() {
        let lines = render_table(&sample(), 80);
        assert!(lines[0].text.starts_with('+'), "boxed at 80 columns");
        assert!(lines.iter().all(|l| l.text.chars().count() <= 79));
    }

    #[test]
    fn a_narrow_terminal_drops_the_frame_then_the_columns() {
        let rows = sample();
        let plain = render_table(&rows, 70);
        assert!(plain.iter().all(|l| !l.text.starts_with('+')), "{plain:#?}");
        assert!(
            plain.iter().all(|l| l.text.chars().count() < 70),
            "{plain:#?}"
        );
        let tiny = render_table(&rows, 40);
        assert!(
            tiny.iter().all(|l| l.text.chars().count() < 40),
            "{tiny:#?}"
        );
        let text: Vec<&str> = tiny.iter().map(|l| l.text.as_str()).collect();
        // Nothing is cut off: every type, the total and every non-zero class.
        for needle in [
            "JPEG: 3 file(s)",
            "PDF: 2 file(s)",
            "ALL: 5 file(s)",
            "structural 3",
            "verified 1",
            "suspect 1",
        ] {
            assert!(
                text.iter().any(|l| l.contains(needle)),
                "{needle:?} missing from {text:#?}"
            );
        }
        assert!(
            text.iter()
                .all(|l| !l.contains(" 0,") && !l.ends_with(" 0")),
            "zero classes are left out: {text:#?}"
        );
    }

    #[test]
    fn a_very_narrow_vertical_table_wraps_instead_of_cutting() {
        let rows = vec![TypeRow {
            kind: "JPEG".into(),
            files: 15,
            verified: 1,
            structural: 2,
            suspect: 3,
            partial: 4,
            repaired: 5,
            bytes: 1_000_000,
        }];
        let lines = render_table(&rows, 30);
        assert!(
            lines.iter().all(|l| l.text.chars().count() < 30),
            "{lines:#?}"
        );
        let joined: String = lines
            .iter()
            .map(|l| l.text.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        for needle in [
            "verified 1",
            "structural 2",
            "suspect 3",
            "partial 4",
            "repaired 5",
        ] {
            assert!(
                joined.contains(needle),
                "{needle:?} missing from {joined:?}"
            );
        }
    }

    #[test]
    fn a_single_type_has_no_total_row() {
        let rows = vec![sample().remove(0)];
        let lines = render_table(&rows, 100);
        assert!(lines.iter().all(|l| l.kind != LineKind::Total));
    }

    #[test]
    fn the_legend_wraps_to_a_narrow_terminal_without_losing_a_class() {
        assert_eq!(legend_for(80).len(), 3, "80 columns keep the compact key");
        for width in [30usize, 40, 60] {
            let lines = legend_for(width);
            assert!(
                lines.iter().all(|l| l.len() + 2 < width),
                "{width}: {lines:#?}"
            );
            let all = lines.join(" ");
            for word in ["VERIFIED", "STRUCT", "SUSPECT", "PARTIAL", "REPAIRED"] {
                assert!(all.contains(word), "{word} missing at {width}: {all}");
            }
            assert!(!all.contains("COMPLETE"));
        }
    }

    #[test]
    fn the_legend_never_calls_structural_output_checked() {
        let legend = legend().join("\n");
        assert!(legend.contains("content not checked"));
        assert!(!legend.contains("COMPLETE"));
    }
}
