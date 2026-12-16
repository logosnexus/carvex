//! D-137: DOCX, XLSX and SQLite carving, validation and repair, end to end
//! through the CLI. Fixtures come from real writers (`LibreOffice`,
//! python-docx, openpyxl, SQLite 3.45); `tests/fixtures/make_d137.py`
//! documents how they were made.

use serde_json::Value;
use std::fs;
use std::path::Path;
use std::process::Command;

const FIXTURES: [(&str, &str); 5] = [
    ("d137_libreoffice.docx", "docx"),
    ("d137_pydocx.docx", "docx"),
    ("d137_openpyxl.xlsx", "xlsx"),
    ("d137_autovac.sqlite", "sqlite"),
    ("d137_wal.sqlite", "sqlite"),
];

fn fixture(name: &str) -> Vec<u8> {
    fs::read(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures")
            .join(name),
    )
    .unwrap()
}

/// Deterministic non-zero filler, so nothing in the gaps looks like padding.
fn filler(len: usize, seed: u32) -> Vec<u8> {
    let mut state = seed.wrapping_mul(2_654_435_761).max(1);
    (0..len)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            (state >> 24) as u8
        })
        .collect()
}

/// Lay payloads out on 4 KiB boundaries with filler between them.
fn image(payloads: &[Vec<u8>]) -> Vec<u8> {
    let mut out = filler(8192, 1);
    for (i, payload) in payloads.iter().enumerate() {
        out.extend_from_slice(payload);
        let pad = (4096 - out.len() % 4096) % 4096 + 4096;
        out.extend_from_slice(&filler(pad, i as u32 + 2));
    }
    out
}

fn scan(image_bytes: &[u8], extra: &[&str]) -> Value {
    let dir = tempfile::tempdir().unwrap();
    let image_path = dir.path().join("image.raw");
    fs::write(&image_path, image_bytes).unwrap();
    let out = dir.path().join("out");
    let report = dir.path().join("report.json");
    let mut args = vec![
        "scan",
        image_path.to_str().unwrap(),
        "-o",
        out.to_str().unwrap(),
        "--mode",
        "raw",
        "--no-fs",
        "--quiet",
        "--json-report",
        report.to_str().unwrap(),
    ];
    args.extend_from_slice(extra);
    let proc = Command::new(env!("CARGO_BIN_EXE_lazare"))
        .args(&args)
        .output()
        .unwrap();
    assert_eq!(
        proc.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&proc.stderr)
    );
    let mut report: Value = serde_json::from_slice(&fs::read(&report).unwrap()).unwrap();
    // Attach the carved bytes so callers can compare them after the tempdir
    // is gone.
    if let Some(files) = report["files"].as_array_mut() {
        for file in files {
            let path = out.join(file["path"].as_str().unwrap());
            let bytes = fs::read(path).unwrap();
            file["_bytes_sha256"] = Value::String(lazare::util::sha256_hex(&bytes));
        }
    }
    report
}

fn files(report: &Value) -> &Vec<Value> {
    report["files"].as_array().unwrap()
}

#[test]
fn d137_complete_files_are_byte_identical_and_verified() {
    let payloads: Vec<Vec<u8>> = FIXTURES.iter().map(|(name, _)| fixture(name)).collect();
    let report = scan(
        &image(&payloads),
        &["--types", "docx,xlsx,sqlite", "--validate", "decode"],
    );
    let found = files(&report);
    assert_eq!(found.len(), FIXTURES.len(), "report: {report:#}");
    for ((name, kind), payload) in FIXTURES.iter().zip(&payloads) {
        let hash = lazare::util::sha256_hex(payload);
        let file = found
            .iter()
            .find(|f| f["sha256"] == hash.as_str())
            .unwrap_or_else(|| panic!("{name} not carved intact: {report:#}"));
        assert_eq!(file["type"], *kind, "{name}");
        assert_eq!(file["validity"], "verified", "{name}: {file:#}");
        assert_eq!(file["_bytes_sha256"], hash.as_str(), "{name}");
        assert_eq!(file["status"], "complete", "{name}");
    }
}

#[test]
fn d137_structure_mode_claims_structure_only() {
    let report = scan(
        &image(&[fixture("d137_pydocx.docx"), fixture("d137_wal.sqlite")]),
        &["--types", "docx,sqlite"],
    );
    let found = files(&report);
    assert_eq!(found.len(), 2, "report: {report:#}");
    for file in found {
        assert_eq!(file["validity"], "structural", "{file:#}");
    }
    let wal = found.iter().find(|f| f["type"] == "sqlite").unwrap();
    assert!(
        wal["notes"].to_string().contains("WAL mode"),
        "WAL databases must say the -wal file is not included: {wal:#}"
    );
}

#[test]
fn d137_docx_and_xlsx_are_told_apart() {
    let image_bytes = image(&[fixture("d137_pydocx.docx"), fixture("d137_openpyxl.xlsx")]);
    let only_xlsx = scan(&image_bytes, &["--types", "xlsx", "--min-score", "0"]);
    let found = files(&only_xlsx);
    assert_eq!(found.len(), 1, "report: {only_xlsx:#}");
    assert_eq!(found[0]["type"], "xlsx");
    let only_docx = scan(&image_bytes, &["--types", "docx", "--min-score", "0"]);
    let found = files(&only_docx);
    assert_eq!(found.len(), 1, "report: {only_docx:#}");
    assert_eq!(found[0]["type"], "docx");
}

#[test]
fn d137_interior_zip_entries_are_not_carved() {
    // Every entry of a package starts with a local file header; only the
    // first one may become a file, even with --min-score 0.
    let report = scan(
        &image(&[fixture("d137_libreoffice.docx")]),
        &[
            "--types",
            "docx,xlsx",
            "--min-score",
            "0",
            "--min-size",
            "1",
        ],
    );
    let found = files(&report);
    assert_eq!(found.len(), 1, "report: {report:#}");
}

#[test]
fn d137_truncated_docx_is_repaired_from_verified_entries() {
    let original = fixture("d137_pydocx.docx");
    // Keep everything up to the middle of the last entries; the central
    // directory is lost and filler follows.
    let cut = original.len() * 9 / 10;
    let report = scan(
        &image(&[original[..cut].to_vec()]),
        &["--types", "docx", "--validate", "decode", "--repair"],
    );
    let found = files(&report);
    assert_eq!(found.len(), 1, "report: {report:#}");
    let file = &found[0];
    assert_eq!(file["validity"], "repaired", "{file:#}");
    assert_eq!(file["repair_validated"], true, "{file:#}");
    assert!(file["sha256_original"].is_string(), "{file:#}");
}

#[test]
fn d137_truncated_sqlite_is_a_whole_page_partial() {
    let original = fixture("d137_autovac.sqlite");
    let cut = 40 * 1024 + 300;
    let report = scan(
        &image(&[original[..cut].to_vec()]),
        &["--types", "sqlite", "--validate", "decode", "--repair"],
    );
    let found = files(&report);
    assert_eq!(found.len(), 1, "report: {report:#}");
    let file = &found[0];
    assert_eq!(file["validity"], "partial", "{file:#}");
    assert_eq!(file["status"], "truncated", "{file:#}");
    // Without the missing pages the carve cannot tell where the database
    // really stopped, so it keeps whole pages up to the end of the medium:
    // at least the 40 present, never a torn page.
    let size = file["carved_size"].as_u64().unwrap();
    assert!(size >= 40 * 1024 && size.is_multiple_of(1024), "{file:#}");
    assert!(size < original.len() as u64, "{file:#}");
}

#[test]
fn d141_default_types_scan_every_supported_format() {
    let payloads: Vec<Vec<u8>> = FIXTURES.iter().map(|(name, _)| fixture(name)).collect();
    let report = scan(&image(&payloads), &[]);
    let found = files(&report);
    assert_eq!(found.len(), FIXTURES.len(), "report: {report:#}");
    for ((name, kind), payload) in FIXTURES.iter().zip(&payloads) {
        let hash = lazare::util::sha256_hex(payload);
        let file = found
            .iter()
            .find(|file| file["sha256"] == hash.as_str())
            .unwrap_or_else(|| panic!("{name} was not carved by the default scan: {report:#}"));
        assert_eq!(file["type"], *kind, "{name}");
    }
    let selected = report["options"]["types"].as_array().unwrap();
    for expected in ["jpg", "png", "pdf", "docx", "xlsx", "sqlite"] {
        assert!(
            selected.iter().any(|kind| kind.as_str() == Some(expected)),
            "default --types omitted {expected}: {report:#}"
        );
    }
}

#[test]
fn d141_explicit_types_still_narrow_the_default() {
    let payloads: Vec<Vec<u8>> = FIXTURES.iter().map(|(name, _)| fixture(name)).collect();
    let report = scan(&image(&payloads), &["--types", "jpeg,png,pdf"]);
    assert!(
        files(&report)
            .iter()
            .all(|file| !matches!(file["type"].as_str(), Some("docx" | "xlsx" | "sqlite"))),
        "an explicit --types list must still narrow the scan: {report:#}"
    );
}

fn verdict(kind: lazare::signatures::FileType, data: &[u8], at_limit: bool) -> String {
    use lazare::signatures::{analyze_with_limits, Need, PdfEofMode, ValidationLimits};
    match analyze_with_limits(
        kind,
        data,
        at_limit,
        PdfEofMode::Smart,
        ValidationLimits::default(),
    ) {
        Need::Analyzed(a) => format!(
            "analyzed end={} complete={} score={} notes={:?}",
            a.end, a.complete, a.score, a.notes
        ),
        Need::More => "more".into(),
        Need::Reject(reason) => format!("reject {reason}"),
        Need::WorkLimit => "work limit".into(),
    }
}

/// H-47 contract for the D-137 analyzers: a prefix may ask for more bytes,
/// but a final verdict on a prefix must equal the verdict on the whole input.
/// Every prefix of the first 2 KiB is checked, then a sample of the rest.
#[test]
fn d137_final_prefix_verdicts_are_stable() {
    use lazare::signatures::FileType;
    for (name, kind) in FIXTURES {
        let kind = match kind {
            "docx" => FileType::Docx,
            "xlsx" => FileType::Xlsx,
            _ => FileType::Sqlite,
        };
        let original = fixture(name);
        let mut tailed = original.clone();
        tailed.extend_from_slice(&filler(3000, 7));
        for (tag, full) in [("whole", &original), ("tailed", &tailed)] {
            let late = verdict(kind, full, true);
            let step = if full.len() <= 16 * 1024 {
                1
            } else {
                full.len() / 600
            };
            let lens = (0..=2048.min(full.len()))
                .chain((2048..=full.len()).step_by(step))
                .chain([original.len().saturating_sub(1), original.len()]);
            for len in lens.filter(|&len| len <= full.len()) {
                let early = verdict(kind, &full[..len], false);
                if early != "more" {
                    assert_eq!(early, late, "{name} {tag}: prefix {len}/{}", full.len());
                }
            }
        }
    }
}
