#![deny(clippy::indexing_slicing, clippy::unwrap_used, clippy::expect_used)]
//! The old `scan` option names, still accepted (D-157).
//!
//! Before parsing, each old option is rewritten to its new form and a
//! deprecation notice is kept for the run to print. Only `scan` options were
//! renamed. Values of options that take one are skipped, so a value that
//! happens to spell an old option is left alone, and nothing after `--` is
//! touched. The old names will be removed in a later release.

use clap::CommandFactory;
use std::collections::BTreeSet;
use std::ffi::OsString;

/// What an old option becomes.
enum Change {
    /// A flag that became one `--recover` method.
    Recover(&'static str),
    /// An option that only changed its name.
    Rename(&'static str),
    /// `--frag-time-limit <ms>`: renamed, and the bare number was milliseconds.
    Milliseconds(&'static str),
    /// `--metadata-history <SOURCES>`: `--recover ntfs-history` plus the sources.
    History,
    /// A flag that only restated the default.
    Drop,
}

const OLD: [(&str, Change); 15] = [
    ("--metadata", Change::Recover("metadata")),
    ("--metadata-history", Change::History),
    ("--fragment-recovery", Change::Recover("fragments")),
    ("--image-reassembly", Change::Recover("images")),
    ("--index-reassembly", Change::Recover("index")),
    ("--free-stream", Change::Recover("free-stream")),
    ("--max-gap", Change::Rename("--fragment-max-gap")),
    (
        "--max-frag-candidates",
        Change::Rename("--fragment-max-candidates"),
    ),
    (
        "--frag-time-limit",
        Change::Milliseconds("--fragment-time-limit"),
    ),
    ("--max-fragments", Change::Rename("--fragment-max-pieces")),
    (
        "--max-decode-bytes",
        Change::Rename("--max-validator-memory"),
    ),
    ("--max-regions", Change::Rename("--report-max-regions")),
    ("--case-id", Change::Rename("--case-number")),
    ("--include-gaps", Change::Drop),
    ("--repair-rescore", Change::Drop),
];

/// The command line with old `scan` options rewritten, and one notice per
/// old option used.
pub(super) fn translate(args: &[OsString]) -> (Vec<OsString>, Vec<String>) {
    let mut out: Vec<OsString> = Vec::with_capacity(args.len());
    let mut notices = BTreeSet::new();
    let mut iter = args.iter();
    if let Some(program) = iter.next() {
        out.push(program.clone());
    }
    let root = super::args::Cli::command();
    let root_values = takes_value(&root);
    // Global options come before the subcommand; the first other word is it.
    let mut in_scan = false;
    let mut scan_values = Vec::new();
    while let Some(arg) = iter.next() {
        let text = arg.to_string_lossy();
        out.push(arg.clone());
        if text == "--" {
            out.extend(iter.cloned());
            return (out, notices.into_iter().collect());
        }
        if text.starts_with('-') {
            if consumes_next(&text, &root_values) {
                if let Some(value) = iter.next() {
                    out.push(value.clone());
                }
            }
            continue;
        }
        if text == "scan" {
            in_scan = true;
            if let Some(scan) = root.find_subcommand("scan") {
                scan_values = takes_value(scan);
            }
        }
        break;
    }
    if !in_scan {
        out.extend(iter.cloned());
        return (out, Vec::new());
    }
    while let Some(arg) = iter.next() {
        let text = arg.to_string_lossy().into_owned();
        if text == "--" {
            out.push(arg.clone());
            out.extend(iter.cloned());
            break;
        }
        let (name, inline) = match text.split_once('=') {
            Some((name, value)) if text.starts_with("--") => {
                (name.to_string(), Some(value.to_string()))
            }
            _ => (text.clone(), None),
        };
        let Some((old, change)) = OLD.iter().find(|(old, _)| *old == name) else {
            out.push(arg.clone());
            if inline.is_none() && consumes_next(&text, &scan_values) {
                if let Some(value) = iter.next() {
                    out.push(value.clone());
                }
            }
            continue;
        };
        let takes_value = matches!(
            change,
            Change::Rename(_) | Change::Milliseconds(_) | Change::History
        );
        let value = if takes_value {
            inline.or_else(|| iter.next().map(|v| v.to_string_lossy().into_owned()))
        } else {
            None
        };
        let with_value = |new: &str, value: Option<String>| match value {
            Some(value) => vec![format!("{new}={value}")],
            None => vec![new.to_string()],
        };
        let (replacement, notice) = match change {
            Change::Recover(method) => (
                vec![format!("--recover={method}")],
                format!("{old} is now --recover {method}"),
            ),
            Change::Rename(new) => (with_value(new, value), format!("{old} is now {new}")),
            Change::Milliseconds(new) => {
                let value = value.map(|v| {
                    if !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit()) {
                        format!("{v}ms")
                    } else {
                        v
                    }
                });
                (
                    with_value(new, value),
                    format!("{old} <MS> is now {new} <DURATION> (for example 500ms or 5s)"),
                )
            }
            Change::History => {
                let mut list = vec!["--recover=ntfs-history".to_string()];
                list.extend(with_value("--history-sources", value));
                (
                    list,
                    format!(
                        "{old} <SOURCES> is now --recover ntfs-history --history-sources <SOURCES>"
                    ),
                )
            }
            Change::Drop => (
                Vec::new(),
                format!("{old} is the default and no longer an option"),
            ),
        };
        out.extend(replacement.into_iter().map(OsString::from));
        notices.insert(notice);
    }
    (out, notices.into_iter().collect())
}

/// The deprecation notice for an old `scan` option name given without its
/// dashes (a config file key), or `None` when the name is not an old one.
pub(super) fn notice_for(command: &str, key: &str) -> Option<String> {
    let old = format!("--{key}");
    if command != "scan" || !OLD.iter().any(|(name, _)| *name == old) {
        return None;
    }
    let args = ["lazare", "scan", old.as_str()].map(OsString::from);
    translate(&args).1.into_iter().next()
}

/// The `--long` and `-s` spellings of every option of `command` that takes a
/// value.
fn takes_value(command: &clap::Command) -> Vec<String> {
    let mut names = Vec::new();
    for arg in command.get_arguments() {
        if arg.is_positional() || !arg.get_action().takes_values() {
            continue;
        }
        if let Some(long) = arg.get_long() {
            names.push(format!("--{long}"));
        }
        if let Some(short) = arg.get_short() {
            names.push(format!("-{short}"));
        }
    }
    names
}

/// Whether `text` is an option whose value is the next word.
fn consumes_next(text: &str, values: &[String]) -> bool {
    if text.starts_with("--") {
        return !text.contains('=') && values.iter().any(|v| v == text);
    }
    // A short cluster such as `-qo DIR`: the value follows only when the
    // option that takes it ends the cluster.
    let shorts: Vec<char> = text.chars().skip(1).collect();
    for (i, c) in shorts.iter().enumerate() {
        if values.iter().any(|v| *v == format!("-{c}")) {
            return i + 1 == shorts.len();
        }
    }
    false
}

#[cfg(test)]
#[allow(clippy::indexing_slicing, clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    fn run(list: &[&str]) -> (Vec<String>, Vec<String>) {
        let args: Vec<OsString> = list.iter().map(OsString::from).collect();
        let (out, notices) = translate(&args);
        (
            out.iter()
                .map(|a| a.to_string_lossy().into_owned())
                .collect(),
            notices,
        )
    }

    #[test]
    fn old_scan_options_become_the_new_ones() {
        let (out, notices) = run(&[
            "lazare",
            "--color",
            "never",
            "scan",
            "d.img",
            "-o",
            "out",
            "--fragment-recovery",
            "--max-gap",
            "8",
            "--frag-time-limit=250",
            "--metadata",
            "--metadata-history",
            "usn,vss",
            "--include-gaps",
            "--case-id",
            "CASE-1",
            "--max-regions=10",
        ]);
        assert_eq!(
            out,
            [
                "lazare",
                "--color",
                "never",
                "scan",
                "d.img",
                "-o",
                "out",
                "--recover=fragments",
                "--fragment-max-gap=8",
                "--fragment-time-limit=250ms",
                "--recover=metadata",
                "--recover=ntfs-history",
                "--history-sources=usn,vss",
                "--case-number=CASE-1",
                "--report-max-regions=10",
            ]
        );
        assert_eq!(notices.len(), 8);
        assert!(notices
            .iter()
            .any(|n| n == "--fragment-recovery is now --recover fragments"));
    }

    #[test]
    fn values_and_other_commands_are_left_alone() {
        let (out, notices) = run(&[
            "lazare",
            "scan",
            "d.img",
            "-o",
            "--metadata",
            "--examiner",
            "--max-gap",
        ]);
        assert_eq!(
            out,
            [
                "lazare",
                "scan",
                "d.img",
                "-o",
                "--metadata",
                "--examiner",
                "--max-gap"
            ]
        );
        assert!(notices.is_empty());
        let (out, notices) = run(&[
            "lazare",
            "scan",
            "d.img",
            "-qo",
            "--metadata",
            "--",
            "--metadata",
        ]);
        assert_eq!(
            out,
            [
                "lazare",
                "scan",
                "d.img",
                "-qo",
                "--metadata",
                "--",
                "--metadata"
            ]
        );
        assert!(notices.is_empty());
        let (out, notices) = run(&["lazare", "image", "src", "-o", "x", "--case-id", "1"]);
        assert_eq!(out, ["lazare", "image", "src", "-o", "x", "--case-id", "1"]);
        assert!(notices.is_empty());
    }
}
