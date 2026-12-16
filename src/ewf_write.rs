#![deny(clippy::indexing_slicing, clippy::unwrap_used, clippy::expect_used)]
//! EWF-E01 writer for `lazare image --output-format e01` (D-138).
//!
//! One segment file, laid out like `EnCase` 4 to 6 and `libewf` write it:
//!
//! ```text
//! file header | header2 | header2 | header | volume |
//!   (sectors | table | table2) x N | data | [error2] | hash | done
//! ```
//!
//! * Chunks are 64 sectors of 512 bytes (32 KiB), zlib-compressed when that
//!   is smaller, otherwise stored with an Adler-32 trailer.
//! * A `sectors` group holds at most 16 375 chunks, the limit every EWF reader
//!   accepts; each `table` carries a base offset (the `EnCase` 6 layout) and is
//!   mirrored by a `table2`.
//! * `header2` holds the case fields in UTF-16 (any script); `header` holds
//!   the same fields in ASCII, with other characters written as `?`.
//! * `hash` holds the MD5 of the media; `error2` lists the sectors that were
//!   written as zeroes because the source could not return them.
//! * A source whose length is not a multiple of 512 is padded with zeroes to
//!   the next sector, as EWF counts whole sectors.
//!
//! Not written: multiple segment files, `digest` (SHA-1), EWF2 (`.Ex01`),
//! encryption and passwords.

use crate::image::{adler32, UnreadableRegion};
use anyhow::{bail, ensure, Context, Result};
use flate2::write::ZlibEncoder;
use flate2::Compression;
use md5::{Digest, Md5};
use rayon::prelude::*;
use std::io::{Seek, SeekFrom, Write};

/// Bytes per sector of a written image.
pub const BYTES_PER_SECTOR: u64 = 512;
/// Sectors per chunk of a written image.
pub const SECTORS_PER_CHUNK: u32 = 64;
/// Bytes per chunk of a written image.
pub const CHUNK_SIZE: usize = 32 * 1024;
/// Chunks per `sectors`/`table` group.
pub const MAX_TABLE_ENTRIES: usize = 16_375;
/// Longest case field `EnCase` accepts.
pub const MAX_FIELD_CHARS: usize = 2999;

const MAGIC: &[u8; 8] = b"EVF\x09\x0d\x0a\xff\x00";
const DESCRIPTOR_LEN: u64 = 76;
const VOLUME_LEN: usize = 1052;
/// Largest relative chunk offset a table entry can hold.
const MAX_ENTRY_OFFSET: u64 = 0x7fff_ffff;

/// How hard the chunks are compressed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum EwfCompression {
    /// Store every chunk with its Adler-32 (largest, fastest).
    None,
    /// zlib level 1 (the default).
    Fast,
    /// zlib level 9 (smallest, slowest).
    Best,
}

impl EwfCompression {
    fn level(self) -> Option<Compression> {
        match self {
            Self::None => None,
            Self::Fast => Some(Compression::fast()),
            Self::Best => Some(Compression::best()),
        }
    }

    /// The volume section's compression level byte.
    fn volume_byte(self) -> u8 {
        match self {
            Self::None => 0,
            Self::Fast => 1,
            Self::Best => 2,
        }
    }

    /// The header section's `r` value.
    fn header_char(self) -> char {
        match self {
            Self::None => 'n',
            Self::Fast => 'f',
            Self::Best => 'b',
        }
    }

    /// The name used on the command line.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Fast => "fast",
            Self::Best => "best",
        }
    }
}

/// The case fields stored in the `header2` and `header` sections.
#[derive(Debug, Clone, Default)]
pub struct EwfMetadata {
    /// Case number (`c`).
    pub case_number: String,
    /// Evidence number (`n`).
    pub evidence_number: String,
    /// Description (`a`).
    pub description: String,
    /// Examiner name (`e`).
    pub examiner: String,
    /// Notes (`t`).
    pub notes: String,
}

impl EwfMetadata {
    /// Refuse a field the header format cannot hold: a tab or line break, or
    /// more than [`MAX_FIELD_CHARS`] characters.
    pub fn validate(&self) -> Result<()> {
        for (name, value) in self.fields() {
            ensure!(
                !value.contains(['\t', '\r', '\n']),
                "--{name} cannot contain a tab or a line break (the E01 header is tab-separated)"
            );
            ensure!(
                value.chars().count() <= MAX_FIELD_CHARS,
                "--{name} is longer than {MAX_FIELD_CHARS} characters"
            );
        }
        Ok(())
    }

    fn fields(&self) -> [(&'static str, &str); 5] {
        [
            ("case-number", &self.case_number),
            ("evidence-number", &self.evidence_number),
            ("description", &self.description),
            ("examiner", &self.examiner),
            ("notes", &self.notes),
        ]
    }
}

/// What the writer needs besides the data.
#[derive(Debug, Clone)]
pub struct EwfSpec {
    /// Source length in bytes; the image holds it rounded up to a sector.
    pub len: u64,
    /// Chunk compression.
    pub compression: EwfCompression,
    /// Case fields.
    pub metadata: EwfMetadata,
    /// Acquisition time (Unix seconds, UTC).
    pub acquired: u64,
    /// The 16-byte segment set identifier.
    pub set_id: [u8; 16],
}

/// The result of a finished image.
#[derive(Debug, Clone)]
pub struct EwfSummary {
    /// MD5 of the media data, as stored in the `hash` section.
    pub md5: [u8; 16],
    /// Bytes of media the image holds (the source rounded up to a sector).
    pub media_len: u64,
    /// Size of the segment file.
    pub file_len: u64,
    /// Number of chunks.
    pub chunks: u64,
    /// `error2` entries written.
    pub error_entries: usize,
}

/// The source rounded up to whole sectors: the media length an E01 holds.
pub fn media_len(len: u64) -> u64 {
    len.div_ceil(BYTES_PER_SECTOR)
        .saturating_mul(BYTES_PER_SECTOR)
}

/// An open `sectors` group: where its descriptor is, where its data starts and
/// the table entries collected so far.
struct Group {
    descriptor: u64,
    base: u64,
    entries: Vec<u32>,
}

/// Streams a raw source into one EWF-E01 segment file.
pub struct EwfWriter<W: Write + Seek> {
    out: W,
    pos: u64,
    spec: EwfSpec,
    media_len: u64,
    chunks_total: u64,
    chunks_done: u64,
    level: Option<Compression>,
    /// Bytes of the current, not yet full, chunk.
    pending: Vec<u8>,
    /// Media bytes accepted so far (the padding included at the end).
    accepted: u64,
    group: Option<Group>,
    md5: Md5,
    volume: [u8; VOLUME_LEN],
    /// A compressed all-zero chunk, reused for empty space.
    zero_chunk: Option<Vec<u8>>,
}

impl<W: Write + Seek> EwfWriter<W> {
    /// Write the file header, `header2`, `header` and `volume` sections.
    pub fn new(mut out: W, spec: EwfSpec) -> Result<Self> {
        spec.metadata.validate()?;
        ensure!(
            spec.len > 0,
            "an E01 image needs at least one byte of media"
        );
        let media_len = media_len(spec.len);
        let chunks_total = media_len.div_ceil(CHUNK_SIZE as u64);
        ensure!(
            u32::try_from(chunks_total).is_ok(),
            "the source needs {chunks_total} chunks; an E01 holds at most {}",
            u32::MAX
        );
        out.seek(SeekFrom::Start(0))?;
        let volume = volume_payload(&spec, media_len, chunks_total)?;
        let level = spec.compression.level();
        let zero_chunk = match level {
            Some(level) => Some(compress(&vec![0u8; CHUNK_SIZE], level)?),
            None => None,
        };
        let mut writer = Self {
            out,
            pos: 0,
            spec,
            media_len,
            chunks_total,
            chunks_done: 0,
            level,
            pending: Vec::with_capacity(CHUNK_SIZE),
            accepted: 0,
            group: None,
            md5: Md5::new(),
            volume,
            zero_chunk,
        };
        let mut file_header = Vec::with_capacity(13);
        file_header.extend_from_slice(MAGIC);
        file_header.push(1);
        file_header.extend_from_slice(&1u16.to_le_bytes());
        file_header.extend_from_slice(&0u16.to_le_bytes());
        writer.put(&file_header)?;
        let header2 = compress(&header2_text(&writer.spec), Compression::best())?;
        writer.section("header2", &header2)?;
        writer.section("header2", &header2)?;
        let header = compress(&header_text(&writer.spec), Compression::best())?;
        writer.section("header", &header)?;
        let volume = writer.volume;
        writer.section("volume", &volume)?;
        Ok(writer)
    }

    /// Append media bytes. More than the declared length is refused.
    pub fn write(&mut self, mut data: &[u8]) -> Result<()> {
        ensure!(
            self.accepted.saturating_add(data.len() as u64) <= self.media_len,
            "more data than the {} bytes declared for the E01 image",
            self.media_len
        );
        self.accepted += data.len() as u64;
        self.md5.update(data);
        if !self.pending.is_empty() {
            let take = (CHUNK_SIZE - self.pending.len()).min(data.len());
            let (head, rest) = data.split_at(take);
            self.pending.extend_from_slice(head);
            data = rest;
            if self.pending.len() == CHUNK_SIZE {
                let chunk = std::mem::take(&mut self.pending);
                self.put_chunks(&[chunk.as_slice()])?;
                self.pending = chunk;
                self.pending.clear();
            }
        }
        let whole = data.len() - data.len() % CHUNK_SIZE;
        let (full, tail) = data.split_at(whole);
        if !full.is_empty() {
            let chunks: Vec<&[u8]> = full.chunks(CHUNK_SIZE).collect();
            self.put_chunks(&chunks)?;
        }
        self.pending.extend_from_slice(tail);
        Ok(())
    }

    /// Pad to a whole sector, write the last chunk and the closing sections
    /// (`data`, `error2`, `hash`, `done`), and return the output.
    pub fn finish(mut self, unreadable: &[UnreadableRegion]) -> Result<(W, EwfSummary)> {
        ensure!(
            self.accepted >= self.spec.len,
            "the E01 image got {} of {} bytes",
            self.accepted,
            self.spec.len
        );
        let padding = self.media_len - self.accepted;
        if padding > 0 {
            let zeroes = vec![0u8; usize::try_from(padding).context("E01 padding")?];
            self.write(&zeroes)?;
        }
        if !self.pending.is_empty() {
            let chunk = std::mem::take(&mut self.pending);
            self.put_chunks(&[chunk.as_slice()])?;
        }
        ensure!(
            self.chunks_done == self.chunks_total,
            "wrote {} of {} E01 chunks",
            self.chunks_done,
            self.chunks_total
        );
        self.close_group()?;
        let volume = self.volume;
        self.section("data", &volume)?;
        let errors = error_entries(unreadable, self.media_len);
        if !errors.is_empty() {
            self.section("error2", &error2_payload(&errors))?;
        }
        let md5: [u8; 16] = self.md5.clone().finalize().into();
        let mut hash = Vec::with_capacity(36);
        hash.extend_from_slice(&md5);
        hash.extend_from_slice(&[0u8; 16]);
        hash.extend_from_slice(&adler32(&hash).to_le_bytes());
        self.section("hash", &hash)?;
        // `done` points at itself and, as in EnCase and FTK Imager 2.9+, has
        // a size of 0.
        let here = self.pos;
        let done = descriptor("done", here, 0);
        self.put(&done)?;
        self.out.flush()?;
        let summary = EwfSummary {
            md5,
            media_len: self.media_len,
            file_len: self.pos,
            chunks: self.chunks_done,
            error_entries: errors.len(),
        };
        Ok((self.out, summary))
    }

    fn put(&mut self, bytes: &[u8]) -> Result<()> {
        self.out
            .write_all(bytes)
            .context("cannot write the E01 image")?;
        self.pos += bytes.len() as u64;
        Ok(())
    }

    /// A section whose payload is known up front; `next` is the byte after it.
    fn section(&mut self, name: &str, payload: &[u8]) -> Result<()> {
        let size = DESCRIPTOR_LEN + payload.len() as u64;
        let next = self.pos + size;
        self.put(&descriptor(name, next, size))?;
        self.put(payload)
    }

    /// Compress (in parallel) and append full chunks, opening and closing
    /// `sectors` groups as needed.
    fn put_chunks(&mut self, chunks: &[&[u8]]) -> Result<()> {
        let level = self.level;
        let zero = self.zero_chunk.as_deref();
        let stored: Vec<Result<(Vec<u8>, bool)>> = chunks
            .par_iter()
            .map(|chunk| encode_chunk(chunk, level, zero))
            .collect();
        for item in stored {
            let (bytes, compressed) = item?;
            self.put_chunk(&bytes, compressed)?;
        }
        Ok(())
    }

    fn put_chunk(&mut self, bytes: &[u8], compressed: bool) -> Result<()> {
        if self.group.is_none() {
            let descriptor = self.pos;
            self.put(&[0u8; DESCRIPTOR_LEN as usize])?;
            self.group = Some(Group {
                descriptor,
                base: self.pos,
                entries: Vec::with_capacity(MAX_TABLE_ENTRIES),
            });
        }
        let pos = self.pos;
        let group = self.group.as_mut().context("no open E01 sectors group")?;
        let relative = pos - group.base;
        ensure!(
            relative <= MAX_ENTRY_OFFSET,
            "an E01 sectors group grew past 2 GiB"
        );
        let mut entry = u32::try_from(relative).context("E01 table entry")?;
        if compressed {
            entry |= 0x8000_0000;
        }
        group.entries.push(entry);
        let full = group.entries.len() >= MAX_TABLE_ENTRIES;
        self.put(bytes)?;
        self.chunks_done += 1;
        if full {
            self.close_group()?;
        }
        Ok(())
    }

    /// Finish the `sectors` section of the open group and write its `table`
    /// and `table2`.
    fn close_group(&mut self) -> Result<()> {
        let Some(group) = self.group.take() else {
            return Ok(());
        };
        let end = self.pos;
        let sectors = descriptor("sectors", end, end - group.descriptor);
        self.out.seek(SeekFrom::Start(group.descriptor))?;
        self.out
            .write_all(&sectors)
            .context("cannot write the E01 sectors descriptor")?;
        self.out.seek(SeekFrom::Start(end))?;
        let table = table_payload(&group.entries, group.base)?;
        self.section("table", &table)?;
        self.section("table2", &table)
    }
}

/// One chunk as stored: zlib when smaller, else the data and its Adler-32.
fn encode_chunk(
    chunk: &[u8],
    level: Option<Compression>,
    zero: Option<&[u8]>,
) -> Result<(Vec<u8>, bool)> {
    if let Some(level) = level {
        let packed = match zero {
            Some(zero) if chunk.len() == CHUNK_SIZE && chunk.iter().all(|&b| b == 0) => {
                zero.to_vec()
            }
            _ => compress(chunk, level)?,
        };
        if packed.len() < chunk.len() {
            return Ok((packed, true));
        }
    }
    let mut stored = Vec::with_capacity(chunk.len() + 4);
    stored.extend_from_slice(chunk);
    stored.extend_from_slice(&adler32(chunk).to_le_bytes());
    Ok((stored, false))
}

fn compress(data: &[u8], level: Compression) -> Result<Vec<u8>> {
    let mut encoder = ZlibEncoder::new(Vec::with_capacity(data.len() / 2 + 64), level);
    encoder.write_all(data).context("zlib")?;
    encoder.finish().context("zlib")
}

/// A 76-byte section descriptor.
fn descriptor(name: &str, next: u64, size: u64) -> [u8; DESCRIPTOR_LEN as usize] {
    let mut out = [0u8; DESCRIPTOR_LEN as usize];
    for (slot, byte) in out.iter_mut().zip(name.bytes().take(16)) {
        *slot = byte;
    }
    write_at(&mut out, 16, &next.to_le_bytes());
    write_at(&mut out, 24, &size.to_le_bytes());
    let checksum = adler32(out.get(..72).unwrap_or_default());
    write_at(&mut out, 72, &checksum.to_le_bytes());
    out
}

/// Copy `bytes` into `out` at `offset`, ignoring what would not fit (every
/// caller writes inside a fixed-size buffer).
fn write_at(out: &mut [u8], offset: usize, bytes: &[u8]) {
    if let Some(slot) = out.get_mut(offset..offset + bytes.len()) {
        slot.copy_from_slice(bytes);
    }
}

fn volume_payload(spec: &EwfSpec, media_len: u64, chunks: u64) -> Result<[u8; VOLUME_LEN]> {
    let mut out = [0u8; VOLUME_LEN];
    write_at(&mut out, 0, &[0x01]); // fixed media
    let chunks = u32::try_from(chunks).context("E01 chunk count")?;
    write_at(&mut out, 4, &chunks.to_le_bytes());
    write_at(&mut out, 8, &SECTORS_PER_CHUNK.to_le_bytes());
    let bytes_per_sector = u32::try_from(BYTES_PER_SECTOR).context("sector size")?;
    write_at(&mut out, 12, &bytes_per_sector.to_le_bytes());
    write_at(&mut out, 16, &(media_len / BYTES_PER_SECTOR).to_le_bytes());
    write_at(&mut out, 36, &[0x01]); // an image file
    write_at(&mut out, 52, &[spec.compression.volume_byte()]);
    write_at(&mut out, 56, &SECTORS_PER_CHUNK.to_le_bytes());
    write_at(&mut out, 64, &spec.set_id);
    let checksum = adler32(out.get(..1048).unwrap_or_default());
    write_at(&mut out, 1048, &checksum.to_le_bytes());
    Ok(out)
}

fn table_payload(entries: &[u32], base: u64) -> Result<Vec<u8>> {
    let count = u32::try_from(entries.len()).context("E01 table entry count")?;
    let mut header = [0u8; 24];
    write_at(&mut header, 0, &count.to_le_bytes());
    write_at(&mut header, 8, &base.to_le_bytes());
    let checksum = adler32(header.get(..20).unwrap_or_default());
    write_at(&mut header, 20, &checksum.to_le_bytes());
    let mut array = Vec::with_capacity(entries.len() * 4);
    for entry in entries {
        array.extend_from_slice(&entry.to_le_bytes());
    }
    let mut out = Vec::with_capacity(24 + array.len() + 4);
    out.extend_from_slice(&header);
    out.extend_from_slice(&array);
    out.extend_from_slice(&adler32(&array).to_le_bytes());
    Ok(out)
}

/// Unreadable byte ranges as `(first sector, sector count)` entries, merged
/// and clipped to the media. A range that starts past sector 2^32 - 1 cannot
/// be expressed in `error2` and is left to the map file.
fn error_entries(unreadable: &[UnreadableRegion], media_len: u64) -> Vec<(u32, u32)> {
    let mut sectors: Vec<(u64, u64)> = unreadable
        .iter()
        .filter(|region| region.len > 0 && region.offset < media_len)
        .map(|region| {
            let start = region.offset / BYTES_PER_SECTOR;
            let end = region
                .offset
                .saturating_add(region.len)
                .min(media_len)
                .div_ceil(BYTES_PER_SECTOR);
            (start, end)
        })
        .collect();
    sectors.sort_unstable();
    let mut merged: Vec<(u64, u64)> = Vec::new();
    for (start, end) in sectors {
        match merged.last_mut() {
            Some(last) if start <= last.1 => last.1 = last.1.max(end),
            _ => merged.push((start, end)),
        }
    }
    let mut out = Vec::new();
    for (start, end) in merged {
        let Ok(first) = u32::try_from(start) else {
            continue;
        };
        let mut left = end - start;
        let mut at = first;
        while left > 0 {
            let count = u32::try_from(left).unwrap_or(u32::MAX);
            out.push((at, count));
            left -= u64::from(count);
            match at.checked_add(count) {
                Some(next) => at = next,
                None => break,
            }
        }
    }
    out
}

fn error2_payload(entries: &[(u32, u32)]) -> Vec<u8> {
    let mut header = vec![0u8; 520];
    let count = u32::try_from(entries.len()).unwrap_or(u32::MAX);
    write_at(&mut header, 0, &count.to_le_bytes());
    let checksum = adler32(header.get(..516).unwrap_or_default());
    write_at(&mut header, 516, &checksum.to_le_bytes());
    let mut array = Vec::with_capacity(entries.len() * 8);
    for (start, count) in entries {
        array.extend_from_slice(&start.to_le_bytes());
        array.extend_from_slice(&count.to_le_bytes());
    }
    header.extend_from_slice(&array);
    header.extend_from_slice(&adler32(&array).to_le_bytes());
    header
}

/// `av` and `ov`: the tool version and platform, cut to the lengths `EnCase`
/// accepts (11 and 23 characters).
fn version_and_platform() -> (String, String) {
    let version: String = env!("CARGO_PKG_VERSION").chars().take(11).collect();
    let platform: String = std::env::consts::OS.chars().take(23).collect();
    (version, platform)
}

/// The `header2` text: UTF-16LE with a byte order mark, newline-separated,
/// dates as Unix seconds (the `EnCase` 4 layout).
fn header2_text(spec: &EwfSpec) -> Vec<u8> {
    let meta = &spec.metadata;
    let (version, platform) = version_and_platform();
    let text = format!(
        "1\nmain\na\tc\tn\te\tt\tav\tov\tm\tu\tp\n{}\t{}\t{}\t{}\t{}\t{version}\t{platform}\t{}\t{}\t0\n\n",
        meta.description, meta.case_number, meta.evidence_number, meta.examiner, meta.notes,
        spec.acquired, spec.acquired
    );
    let mut out = vec![0xff, 0xfe];
    for unit in text.encode_utf16() {
        out.extend_from_slice(&unit.to_le_bytes());
    }
    out
}

/// The `header` text: ASCII, CR LF line ends, dates as `YYYY M D h m s`
/// (UTC). Characters outside ASCII are written as `?`; `header2` keeps them.
fn header_text(spec: &EwfSpec) -> Vec<u8> {
    let meta = &spec.metadata;
    let (version, platform) = version_and_platform();
    let date = encase_date(spec.acquired);
    let text = format!(
        "1\r\nmain\r\nc\tn\ta\te\tt\tav\tov\tm\tu\tp\tr\r\n{}\t{}\t{}\t{}\t{}\t{version}\t{platform}\t{date}\t{date}\t0\t{}\r\n\r\n",
        meta.case_number,
        meta.evidence_number,
        meta.description,
        meta.examiner,
        meta.notes,
        spec.compression.header_char()
    );
    text.chars()
        .map(|c| if c.is_ascii() { c as u8 } else { b'?' })
        .collect()
}

/// `2026 12 14 10 42 11` for a Unix time (UTC).
fn encase_date(unix: u64) -> String {
    let iso = crate::util::iso8601_utc(unix);
    // `2026-12-14T10:42:11Z`
    let parts: Vec<u64> = iso
        .split(['-', 'T', ':', 'Z'])
        .filter(|part| !part.is_empty())
        .filter_map(|part| part.parse().ok())
        .collect();
    match parts.as_slice() {
        [year, month, day, hour, minute, second] => {
            format!("{year} {month} {day} {hour} {minute} {second}")
        }
        _ => "1970 1 1 0 0 0".to_string(),
    }
}

/// A random-looking version 4 identifier for the segment set, from the time,
/// the process and `salt` (no random source is needed for uniqueness here).
pub fn set_identifier(salt: &[u8]) -> [u8; 16] {
    use sha2::{Digest, Sha256};
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or_default();
    let mut hasher = Sha256::new();
    hasher.update(nanos.to_le_bytes());
    hasher.update(std::process::id().to_le_bytes());
    hasher.update(salt);
    let digest = hasher.finalize();
    let mut id = [0u8; 16];
    for (slot, byte) in id.iter_mut().zip(digest.iter()) {
        *slot = *byte;
    }
    if let Some(byte) = id.get_mut(6) {
        *byte = (*byte & 0x0f) | 0x40;
    }
    if let Some(byte) = id.get_mut(8) {
        *byte = (*byte & 0x3f) | 0x80;
    }
    id
}

/// Refuse an output name E01 readers would not open as the first segment.
pub fn check_output_name(path: &std::path::Path) -> Result<()> {
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
    if !ext.eq_ignore_ascii_case("e01") {
        bail!(
            "an E01 image must be named *.E01 (got '{}'); E01 readers find the segment by \
             its extension",
            path.display()
        );
    }
    // D-140: readers take an existing `.E02` beside it as segment 2 of the
    // new image, which then fails to open (or, with matching geometry, reads
    // another acquisition's data).
    if let Some(second) = crate::image::existing_second_segment(path) {
        bail!(
            "'{}' already exists beside the output; E01 readers would take it as segment 2 \
             of the new image. Move the old segments away or choose another name",
            second.display()
        );
    }
    Ok(())
}

#[cfg(test)]
#[allow(clippy::indexing_slicing, clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn spec(len: u64, compression: EwfCompression) -> EwfSpec {
        EwfSpec {
            len,
            compression,
            metadata: EwfMetadata {
                case_number: "C-1".into(),
                examiner: "Nguyễn Văn A".into(),
                ..EwfMetadata::default()
            },
            acquired: 1_797_244_931,
            set_id: [7; 16],
        }
    }

    fn sections(file: &[u8]) -> Vec<(String, u64, u64, u64)> {
        let mut out = Vec::new();
        let mut pos = 13u64;
        loop {
            let d = &file[pos as usize..pos as usize + 76];
            assert_eq!(
                u32::from_le_bytes(d[72..76].try_into().unwrap()),
                adler32(&d[..72])
            );
            let name = String::from_utf8_lossy(&d[..16])
                .trim_end_matches('\0')
                .to_string();
            let next = u64::from_le_bytes(d[16..24].try_into().unwrap());
            let size = u64::from_le_bytes(d[24..32].try_into().unwrap());
            out.push((name.clone(), pos, next, size));
            if name == "done" {
                assert_eq!(next, pos);
                assert_eq!(pos + 76, file.len() as u64);
                return out;
            }
            assert_eq!(pos + size, next, "{name}");
            pos = next;
        }
    }

    fn write_image(data: &[u8], compression: EwfCompression) -> (Vec<u8>, EwfSummary) {
        let mut writer = EwfWriter::new(
            Cursor::new(Vec::new()),
            spec(data.len() as u64, compression),
        )
        .unwrap();
        for piece in data.chunks(10_000) {
            writer.write(piece).unwrap();
        }
        let (out, summary) = writer.finish(&[]).unwrap();
        (out.into_inner(), summary)
    }

    #[test]
    fn the_section_chain_is_complete_and_checksummed() {
        let data: Vec<u8> = (0..100_000u32).map(|i| (i % 251) as u8).collect();
        let (file, summary) = write_image(&data, EwfCompression::Fast);
        let names: Vec<String> = sections(&file).into_iter().map(|s| s.0).collect();
        assert_eq!(
            names,
            [
                "header2", "header2", "header", "volume", "sectors", "table", "table2", "data",
                "hash", "done"
            ]
        );
        assert_eq!(summary.media_len, 100_352);
        assert_eq!(summary.chunks, 4);
        let mut padded = data;
        padded.resize(100_352, 0);
        assert_eq!(summary.md5, <[u8; 16]>::from(Md5::digest(&padded)));
        assert_eq!(summary.file_len, file.len() as u64);
    }

    #[test]
    fn headers_keep_unicode_in_header2_only() {
        let s = spec(512, EwfCompression::None);
        let ascii = String::from_utf8(header_text(&s)).unwrap();
        assert!(ascii.contains("Nguy?n V?n A"), "{ascii}");
        assert!(ascii.contains("2026 12 14"), "{ascii}");
        let wide = header2_text(&s);
        let units: Vec<u16> = wide[2..]
            .chunks(2)
            .map(|p| u16::from_le_bytes([p[0], p[1]]))
            .collect();
        assert!(String::from_utf16(&units).unwrap().contains("Nguyễn Văn A"));
    }

    #[test]
    fn bad_fields_and_overruns_are_refused() {
        let mut s = spec(512, EwfCompression::Fast);
        s.metadata.notes = "a\tb".into();
        assert!(EwfWriter::new(Cursor::new(Vec::new()), s).is_err());
        let mut writer =
            EwfWriter::new(Cursor::new(Vec::new()), spec(512, EwfCompression::Fast)).unwrap();
        assert!(writer.write(&[0u8; 513]).is_err());
        let writer =
            EwfWriter::new(Cursor::new(Vec::new()), spec(512, EwfCompression::Fast)).unwrap();
        assert!(writer.finish(&[]).is_err(), "a short source is refused");
        assert!(check_output_name(std::path::Path::new("disk.raw")).is_err());
        assert!(check_output_name(std::path::Path::new("disk.e01")).is_ok());
    }

    #[test]
    fn d140_output_beside_an_old_second_segment_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let output = dir.path().join("case.E01");
        assert!(check_output_name(&output).is_ok());
        std::fs::write(dir.path().join("case.E02"), b"old").unwrap();
        let error = check_output_name(&output).unwrap_err().to_string();
        assert!(error.contains("case.E02"), "{error}");
        let lower = dir.path().join("other.e01");
        std::fs::write(dir.path().join("other.e02"), b"old").unwrap();
        assert!(check_output_name(&lower).is_err());
    }

    fn region(offset: u64, len: u64) -> UnreadableRegion {
        UnreadableRegion {
            offset,
            len,
            reason: "test".into(),
            detail: None,
        }
    }

    #[test]
    fn error_entries_merge_and_round_out_to_sectors() {
        let regions = [region(1000, 100), region(1050, 2000), region(10_000, 1)];
        assert_eq!(
            error_entries(&regions, 1 << 20),
            vec![(1, 5), (19, 1)],
            "bytes 1000..3050 are sectors 1..6, byte 10000 is sector 19"
        );
    }
}
