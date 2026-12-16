use super::*;

fn collect(buf: &[u8], needle: &[u8]) -> Vec<usize> {
    let mut out = Vec::new();
    for_each_header(buf, needle, |rel| {
        out.push(rel);
        true
    });
    out
}

fn expected(buf: &[u8], needle: &[u8]) -> Vec<usize> {
    memchr::memmem::find_iter(buf, needle).collect()
}

/// H-50: zero-page tiling must return exactly the whole-slice offsets,
/// including needles at 4 KiB boundaries, inside zero pages and at the end.
#[test]
fn zero_page_walk_matches_the_whole_slice_walk() {
    let mut data = vec![0u8; 6 * 4096 + 37];
    for (i, b) in data.iter_mut().enumerate() {
        *b = (i.wrapping_mul(31).wrapping_add(7) % 251 + 1) as u8;
    }
    // Keep pages 1 and 4 fully zero; headers are placed only where they do
    // not turn those pages non-zero.
    data[4096..8192].fill(0);
    data[4 * 4096..5 * 4096].fill(0);
    for needle in [
        FileType::Jpeg.header(),
        FileType::Png.header(),
        FileType::Pdf.header(),
    ] {
        for &at in &[
            0usize,
            1,
            4088,
            4093,
            4095,
            8192,
            12280,
            16376,
            16381,
            20480,
            24568,
            24573,
            data.len() - needle.len(),
        ] {
            if let Some(slot) = data.get_mut(at..at + needle.len()) {
                slot.copy_from_slice(needle);
            }
        }
        assert_eq!(
            collect(&data, needle),
            expected(&data, needle),
            "{needle:?}"
        );
    }
    // One shared walker serves all types without changing any list.
    let walker = HeaderWalker::new(&data);
    for needle in [
        FileType::Jpeg.header(),
        FileType::Png.header(),
        FileType::Pdf.header(),
    ] {
        let mut shared = Vec::new();
        walker.for_each(&data, needle, |rel| {
            shared.push(rel);
            true
        });
        assert_eq!(shared, expected(&data, needle), "shared {needle:?}");
    }

    // Boundary-straddling placements turn the touched page non-zero; the
    // walk must still agree with the whole-slice search.
    let mut straddle = vec![0u8; 4 * 4096 + 9];
    for (i, b) in straddle.iter_mut().enumerate() {
        *b = (i.wrapping_mul(17).wrapping_add(3) % 250 + 1) as u8;
    }
    straddle[3 * 4096..4 * 4096].fill(0);
    for needle in [
        FileType::Jpeg.header(),
        FileType::Png.header(),
        FileType::Pdf.header(),
    ] {
        for &at in &[4090usize, 4093, 4095, 8190, 8191, 12285] {
            if let Some(slot) = straddle.get_mut(at..at + needle.len()) {
                slot.copy_from_slice(needle);
            }
        }
        assert_eq!(
            collect(&straddle, needle),
            expected(&straddle, needle),
            "straddle {needle:?}"
        );
    }
}

#[test]
fn zero_page_walk_stops_when_the_visitor_returns_false() {
    let mut data = vec![0u8; 3 * 4096];
    for (i, b) in data.iter_mut().enumerate() {
        *b = (i.wrapping_mul(13).wrapping_add(5) % 249 + 2) as u8;
    }
    data[4096..8192].fill(0);
    let needle = FileType::Jpeg.header();
    for &at in &[0usize, 100, 4093, 8192, 12000] {
        data[at..at + needle.len()].copy_from_slice(needle);
    }
    let all = expected(&data, needle);
    assert!(all.len() >= 3);
    let mut first_two = Vec::new();
    for_each_header(&data, needle, |rel| {
        first_two.push(rel);
        first_two.len() < 2
    });
    assert_eq!(first_two, all[..2]);
}

#[test]
fn zero_containing_needle_uses_the_whole_slice() {
    let needle = b"\x00AB";
    let mut data = vec![0u8; 2 * 4096 + 5];
    for (i, b) in data.iter_mut().enumerate() {
        *b = (i % 7 + 1) as u8;
    }
    data[4096..8192].fill(0);
    for &at in &[0usize, 4094, 8190, 8191] {
        data[at..at + needle.len()].copy_from_slice(needle);
    }
    assert_eq!(collect(&data, needle), expected(&data, needle));
}
