//! One-line hints that go with a fatal error.
//!
//! A hint is advice, never a diagnosis: it is chosen from the error kind or a
//! stable fragment of the message and falls back to a generic pointer, so an
//! error always comes with a next step.

use std::io::ErrorKind;

/// Pointer used when nothing more specific applies.
pub(crate) const GENERIC: &str =
    "re-run with --debug for the full error chain; `carvex scan --help` lists every option";

/// The fragments of an error message that have a more specific hint.
const BY_MESSAGE: [(&str, &str); 6] = [
    (
        "is not empty",
        "pass an empty directory to -o, or --force to write into this one \
         (a --log-file inside -o also counts as content)",
    ),
    (
        "filesystem detection failed",
        "the image may hold no FAT32/NTFS volume; try --mode raw --no-fs, or inspect it \
         with `carvex info <image>`",
    ),
    (
        "requires filesystem detection",
        "drop --no-fs, or run `carvex info <image>` to see which volumes are detected",
    ),
    (
        "requires at least one selected volume",
        "run `carvex info <image>` to see the volumes, then pick one with --partition",
    ),
    (
        "exceeds --max-memory",
        "raise --max-memory, or lower --threads and --chunk-size",
    ),
    (
        "B-06 limits require",
        "add --fragment-recovery, or remove --max-gap/--max-frag-candidates/--frag-time-limit",
    ),
];

/// Choose a hint for `err`.
pub(crate) fn hint_for(err: &anyhow::Error) -> &'static str {
    let text = format!("{err:#}");
    for (fragment, hint) in BY_MESSAGE {
        if text.contains(fragment) {
            return hint;
        }
    }
    let io_kind = err
        .chain()
        .find_map(|cause| cause.downcast_ref::<std::io::Error>())
        .map(std::io::Error::kind);
    match io_kind {
        Some(ErrorKind::NotFound) => "check that the path exists and is spelled correctly",
        Some(ErrorKind::PermissionDenied) => {
            "check read permission on the image and write permission on the output directory"
        }
        Some(ErrorKind::StorageFull) => {
            "free space in the output directory, or choose another one with -o"
        }
        Some(ErrorKind::BrokenPipe) => "the reader of a pipe closed it; no data was lost on disk",
        _ => GENERIC,
    }
}

#[cfg(test)]
#[allow(clippy::indexing_slicing, clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use anyhow::Context;

    #[test]
    fn message_fragments_pick_their_hint() {
        let err =
            anyhow::anyhow!("output directory 'x' is not empty (use --force to write anyway)");
        assert!(hint_for(&err).contains("--force"));
        let err = anyhow::anyhow!("--metadata requires at least one selected volume");
        assert!(hint_for(&err).contains("carvex info"));
    }

    #[test]
    fn the_io_kind_is_found_through_context() {
        let io = std::io::Error::from(ErrorKind::NotFound);
        let err = Err::<(), _>(io).context("cannot open 'x'").unwrap_err();
        assert!(hint_for(&err).contains("path exists"), "{}", hint_for(&err));
        let denied = Err::<(), _>(std::io::Error::from(ErrorKind::PermissionDenied))
            .context("cannot open 'x'")
            .unwrap_err();
        assert!(hint_for(&denied).contains("permission"));
    }

    #[test]
    fn everything_else_gets_the_generic_pointer() {
        let err = anyhow::anyhow!("something nobody predicted");
        assert_eq!(hint_for(&err), GENERIC);
        assert!(GENERIC.contains("--debug"));
    }
}
