#![deny(clippy::indexing_slicing, clippy::unwrap_used, clippy::expect_used)]
//! A small, bounded EXIF reader for the selection aids of the HTML report.
//!
//! Only the handful of tags a person uses to tell photos apart are read: the
//! camera make and model, the capture time and the orientation.  Every offset
//! comes from the (untrusted) file, so every read is checked, the number of
//! segments and IFD entries is capped and text is reduced to printable ASCII.

const MAX_SEGMENTS: usize = 64;
const MAX_ENTRIES: usize = 512;
const MAX_TEXT: usize = 64;
const TAG_MAKE: u16 = 0x010F;
const TAG_MODEL: u16 = 0x0110;
const TAG_DATE_TIME: u16 = 0x0132;
const TAG_ORIENTATION: u16 = 0x0112;
const TAG_EXIF_IFD: u16 = 0x8769;
const TAG_DATE_ORIGINAL: u16 = 0x9003;
const TYPE_ASCII: u16 = 2;
const TYPE_SHORT: u16 = 3;
const TYPE_LONG: u16 = 4;

/// EXIF fields the report shows.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ExifInfo {
    /// Camera manufacturer (`Make`).
    pub make: Option<String>,
    /// Camera model (`Model`).
    pub model: Option<String>,
    /// Capture time as `YYYY-MM-DD HH:MM:SS`, from `DateTimeOriginal` or else
    /// `DateTime`.
    pub taken: Option<String>,
    /// EXIF orientation (1-8) when present.
    pub orientation: Option<u16>,
}

impl ExifInfo {
    /// `Make Model` without repeating the make when the model already starts
    /// with it (`Canon` + `Canon EOS 5D` is just `Canon EOS 5D`).
    pub fn camera(&self) -> Option<String> {
        match (self.make.as_deref(), self.model.as_deref()) {
            (Some(make), Some(model)) if model.starts_with(make) => Some(model.to_string()),
            (Some(make), Some(model)) => Some(format!("{make} {model}")),
            (Some(only), None) | (None, Some(only)) => Some(only.to_string()),
            (None, None) => None,
        }
    }

    /// The calendar day of the capture time, `YYYY-MM-DD`.
    pub fn day(&self) -> Option<&str> {
        self.taken.as_deref().and_then(|t| t.get(..10))
    }
}

/// Read the EXIF block of a JPEG, if it has a well-formed one.
pub fn parse_jpeg(bytes: &[u8]) -> Option<ExifInfo> {
    if bytes.get(..2)? != [0xFF, 0xD8] {
        return None;
    }
    let mut pos = 2usize;
    for _ in 0..MAX_SEGMENTS {
        // Skip fill bytes, then read the marker.
        while bytes.get(pos) == Some(&0xFF) && bytes.get(pos + 1) == Some(&0xFF) {
            pos += 1;
        }
        if bytes.get(pos) != Some(&0xFF) {
            return None;
        }
        let marker = *bytes.get(pos + 1)?;
        match marker {
            // Start of scan, end of image: no more metadata segments.
            0xDA | 0xD9 => return None,
            // Standalone markers carry no length.
            0x01 | 0xD0..=0xD8 => {
                pos += 2;
                continue;
            }
            _ => {}
        }
        let len = usize::from(u16::from_be_bytes([
            *bytes.get(pos + 2)?,
            *bytes.get(pos + 3)?,
        ]));
        if len < 2 {
            return None;
        }
        let payload = bytes.get(pos + 4..pos + 2 + len)?;
        if marker == 0xE1 {
            if let Some(tiff) = payload.strip_prefix(b"Exif\0\0") {
                return parse_tiff(tiff);
            }
        }
        pos += 2 + len;
    }
    None
}

#[derive(Clone, Copy)]
struct Reader<'a> {
    data: &'a [u8],
    little: bool,
}

impl Reader<'_> {
    fn u16_at(&self, at: usize) -> Option<u16> {
        let raw = [*self.data.get(at)?, *self.data.get(at + 1)?];
        Some(if self.little {
            u16::from_le_bytes(raw)
        } else {
            u16::from_be_bytes(raw)
        })
    }

    fn u32_at(&self, at: usize) -> Option<u32> {
        let raw = [
            *self.data.get(at)?,
            *self.data.get(at + 1)?,
            *self.data.get(at + 2)?,
            *self.data.get(at + 3)?,
        ];
        Some(if self.little {
            u32::from_le_bytes(raw)
        } else {
            u32::from_be_bytes(raw)
        })
    }
}

/// One 12-byte IFD entry.
struct Entry {
    tag: u16,
    kind: u16,
    count: usize,
    /// Offset of the 4-byte value/offset field.
    field: usize,
}

fn entries(reader: &Reader<'_>, ifd: usize) -> Option<Vec<Entry>> {
    let count = usize::from(reader.u16_at(ifd)?);
    let mut out = Vec::new();
    for index in 0..count.min(MAX_ENTRIES) {
        let at = ifd.checked_add(2)?.checked_add(index.checked_mul(12)?)?;
        out.push(Entry {
            tag: reader.u16_at(at)?,
            kind: reader.u16_at(at + 2)?,
            count: usize::try_from(reader.u32_at(at + 4)?).ok()?,
            field: at + 8,
        });
    }
    Some(out)
}

fn text(reader: &Reader<'_>, entry: &Entry) -> Option<String> {
    if entry.kind != TYPE_ASCII || entry.count == 0 {
        return None;
    }
    let start = if entry.count <= 4 {
        entry.field
    } else {
        usize::try_from(reader.u32_at(entry.field)?).ok()?
    };
    let raw = reader
        .data
        .get(start..start.checked_add(entry.count.min(256))?)?;
    let end = raw.iter().position(|b| *b == 0).unwrap_or(raw.len());
    let clean: String = raw
        .get(..end)?
        .iter()
        .filter(|b| (0x20..=0x7E).contains(*b))
        .map(|b| char::from(*b))
        .take(MAX_TEXT)
        .collect();
    let clean = clean.trim().to_string();
    (!clean.is_empty()).then_some(clean)
}

fn number(reader: &Reader<'_>, entry: &Entry) -> Option<u32> {
    match entry.kind {
        TYPE_SHORT if entry.count >= 1 => reader.u16_at(entry.field).map(u32::from),
        TYPE_LONG if entry.count >= 1 => reader.u32_at(entry.field),
        _ => None,
    }
}

/// `2023:07:04 15:30:00` -> `2023-07-04 15:30:00`; anything else is rejected.
fn normalise_time(raw: &str) -> Option<String> {
    let bytes = raw.as_bytes();
    if bytes.len() != 19 {
        return None;
    }
    let digit = |at: usize| bytes.get(at).is_some_and(u8::is_ascii_digit);
    let shape = [4, 7, 10, 13, 16]
        .iter()
        .zip(b":: ::")
        .all(|(at, sep)| bytes.get(*at) == Some(sep))
        && (0..19)
            .filter(|at| ![4, 7, 10, 13, 16].contains(at))
            .all(digit);
    if !shape {
        return None;
    }
    let month: u32 = raw.get(5..7)?.parse().ok()?;
    let day: u32 = raw.get(8..10)?.parse().ok()?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    Some(format!(
        "{}-{}-{} {}",
        raw.get(..4)?,
        raw.get(5..7)?,
        raw.get(8..10)?,
        raw.get(11..)?
    ))
}

fn parse_tiff(tiff: &[u8]) -> Option<ExifInfo> {
    let little = match tiff.get(..2)? {
        b"II" => true,
        b"MM" => false,
        _ => return None,
    };
    let reader = Reader { data: tiff, little };
    if reader.u16_at(2)? != 42 {
        return None;
    }
    let ifd0 = usize::try_from(reader.u32_at(4)?).ok()?;
    let mut info = ExifInfo::default();
    let mut original = None;
    let mut digitised = None;
    let mut exif_ifd = None;
    for entry in entries(&reader, ifd0)? {
        match entry.tag {
            TAG_MAKE => info.make = text(&reader, &entry),
            TAG_MODEL => info.model = text(&reader, &entry),
            TAG_DATE_TIME => digitised = text(&reader, &entry),
            TAG_ORIENTATION => {
                info.orientation = number(&reader, &entry)
                    .and_then(|v| u16::try_from(v).ok())
                    .filter(|v| (1..=8).contains(v));
            }
            TAG_EXIF_IFD => exif_ifd = number(&reader, &entry),
            _ => {}
        }
    }
    if let Some(offset) = exif_ifd.and_then(|o| usize::try_from(o).ok()) {
        if let Some(list) = entries(&reader, offset) {
            original = list
                .iter()
                .find(|e| e.tag == TAG_DATE_ORIGINAL)
                .and_then(|e| text(&reader, e));
        }
    }
    info.taken = original
        .as_deref()
        .and_then(normalise_time)
        .or_else(|| digitised.as_deref().and_then(normalise_time));
    (info != ExifInfo::default()).then_some(info)
}

#[cfg(test)]
#[allow(clippy::indexing_slicing, clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    fn tiff(little: bool) -> Vec<u8> {
        type Put16 = fn(u16) -> [u8; 2];
        type Put32 = fn(u32) -> [u8; 4];
        let (u16b, u32b): (Put16, Put32) = if little {
            (u16::to_le_bytes, u32::to_le_bytes)
        } else {
            (u16::to_be_bytes, u32::to_be_bytes)
        };
        let mut out = Vec::new();
        out.extend_from_slice(if little { b"II" } else { b"MM" });
        out.extend_from_slice(&u16b(42));
        out.extend_from_slice(&u32b(8));
        // IFD0: Make, Model, Orientation, ExifIFD pointer.
        let make = b"Canon\0";
        let model = b"Canon EOS 5D\0";
        out.extend_from_slice(&u16b(4));
        let strings_at = 8 + 2 + 4 * 12 + 4;
        let exif_at = strings_at + make.len() + model.len();
        let mut entry = |tag: u16, kind: u16, count: u32, value: [u8; 4]| {
            out.extend_from_slice(&u16b(tag));
            out.extend_from_slice(&u16b(kind));
            out.extend_from_slice(&u32b(count));
            out.extend_from_slice(&value);
        };
        entry(TAG_MAKE, 2, 6, u32b(u32::try_from(strings_at).unwrap()));
        entry(
            TAG_MODEL,
            2,
            13,
            u32b(u32::try_from(strings_at + make.len()).unwrap()),
        );
        let mut orient = [0u8; 4];
        orient[..2].copy_from_slice(&u16b(6));
        entry(TAG_ORIENTATION, 3, 1, orient);
        entry(TAG_EXIF_IFD, 4, 1, u32b(u32::try_from(exif_at).unwrap()));
        out.extend_from_slice(&u32b(0));
        out.extend_from_slice(make);
        out.extend_from_slice(model);
        // ExifIFD: DateTimeOriginal.
        let date = b"2023:07:04 15:30:00\0";
        out.extend_from_slice(&u16b(1));
        out.extend_from_slice(&u16b(TAG_DATE_ORIGINAL));
        out.extend_from_slice(&u16b(2));
        out.extend_from_slice(&u32b(20));
        out.extend_from_slice(&u32b(u32::try_from(exif_at + 2 + 12 + 4).unwrap()));
        out.extend_from_slice(&u32b(0));
        out.extend_from_slice(date);
        out
    }

    fn jpeg_with(tiff: &[u8]) -> Vec<u8> {
        let mut payload = b"Exif\0\0".to_vec();
        payload.extend_from_slice(tiff);
        let mut out = vec![0xFF, 0xD8, 0xFF, 0xE1];
        out.extend_from_slice(&u16::try_from(payload.len() + 2).unwrap().to_be_bytes());
        out.extend_from_slice(&payload);
        out.extend_from_slice(&[0xFF, 0xDA, 0x00, 0x02]);
        out
    }

    #[test]
    fn both_byte_orders_are_read() {
        for little in [true, false] {
            let info = parse_jpeg(&jpeg_with(&tiff(little))).expect("exif");
            assert_eq!(info.make.as_deref(), Some("Canon"));
            assert_eq!(info.model.as_deref(), Some("Canon EOS 5D"));
            assert_eq!(info.camera().as_deref(), Some("Canon EOS 5D"));
            assert_eq!(info.taken.as_deref(), Some("2023-07-04 15:30:00"));
            assert_eq!(info.day(), Some("2023-07-04"));
            assert_eq!(info.orientation, Some(6));
        }
    }

    #[test]
    fn hostile_offsets_and_truncation_never_panic() {
        let good = jpeg_with(&tiff(true));
        for cut in 0..good.len() {
            let _ = parse_jpeg(&good[..cut]);
        }
        for at in 0..good.len() {
            for value in [0u8, 0xFF, 0x7F, 0x80] {
                let mut bad = good.clone();
                bad[at] = value;
                let _ = parse_jpeg(&bad);
            }
        }
    }

    #[test]
    fn text_is_reduced_to_printable_ascii() {
        let mut data = tiff(true);
        // Overwrite the make text with markup, a NUL-free control byte and non-ASCII.
        let at = data.windows(5).position(|w| w == b"Canon").unwrap();
        data[at..at + 5].copy_from_slice(b"<b>\x07\xE9");
        let info = parse_jpeg(&jpeg_with(&data)).expect("exif");
        assert_eq!(info.make.as_deref(), Some("<b>"));
    }

    #[test]
    fn impossible_dates_are_dropped() {
        assert_eq!(normalise_time("2023:13:04 15:30:00"), None);
        assert_eq!(normalise_time("2023:07:00 15:30:00"), None);
        assert_eq!(normalise_time("2023-07-04 15:30:00"), None);
        assert_eq!(
            normalise_time("2023:07:04 15:30:00").as_deref(),
            Some("2023-07-04 15:30:00")
        );
    }
}
