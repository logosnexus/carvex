use super::*;
use crate::io::tests::MemSource;

const CARVE_END: u64 = 100;

/// A 100-byte carve with `after` behind it; the candidate's extent ends at
/// `extent_end`, or at the end of the data.
fn follows(after: &[u8], extent_end: Option<u64>) -> bool {
    let mut data = vec![b'x'; usize::try_from(CARVE_END).unwrap()];
    data.extend_from_slice(after);
    let extent_end = extent_end.unwrap_or(data.len() as u64);
    let candidate = Candidate {
        offset: 0,
        extent_end,
        extent_id: 0,
        kind: FileType::Pdf,
    };
    let stop = Stop::new(Instant::now(), Duration::ZERO, None);
    footer_follows_carve(&MemSource::new(data), &candidate, CARVE_END, &stop)
}

#[test]
fn another_footer_after_the_carve_is_seen() {
    assert!(follows(b"\0\0\0\0 more of the file %%EOF\n", None));
    assert!(!follows(b"\0\0\0\0 nothing that ends a file", None));
    assert!(!follows(b"", None));
}

#[test]
fn the_next_document_header_ends_the_reach() {
    assert!(
        !follows(b"\0\0%PDF-1.4\n1 0 obj\nendobj\n%%EOF\n", None),
        "a footer behind the next header belongs to that document"
    );
    assert!(follows(b"\0..%%EOF\n\0%PDF-1.4\n", None));
}

#[test]
fn the_reach_and_the_extent_bound_the_look() {
    let mut far = vec![0u8; usize::try_from(TRAILING_FOOTER_REACH).unwrap()];
    far.extend_from_slice(b"%%EOF\n");
    assert!(
        !follows(&far, None),
        "a footer beyond the reach is not seen"
    );
    let mut near = vec![0u8; usize::try_from(TRAILING_FOOTER_REACH).unwrap() - 8];
    near.extend_from_slice(b"%%EOF\n");
    assert!(follows(&near, None), "a footer inside the reach is seen");
    // The footer is there, but the extent ends before it.
    assert!(!follows(b"\0\0\0%%EOF\n", Some(CARVE_END + 2)));
    assert!(follows(b"\0\0\0%%EOF\n", Some(CARVE_END + 8)));
}
