//! Expert Witness Compression Format (EWF-E01) reader.
//!
//! This implements the classic EWF-E01 layout used by FTK Imager and `EnCase`:
//! 13-byte segment headers, 76-byte section descriptors, a volume section,
//! `sectors` data and one or more `table` sections per segment.  Both zlib
//! compressed and Adler-32 protected uncompressed chunks are supported.  EWF2
//! (`.Ex01`), encrypted images and Logical Evidence Files (`.L01`) are not.

// H-11: hostile container fields must be handled with checked access.
#![deny(clippy::indexing_slicing, clippy::unwrap_used, clippy::expect_used)]

use super::{adler32, le_u16, le_u32, le_u64, record_unreadable_detail, OnReadError, RegionLog};
use crate::io::{read_vec_at, ImageSource, RawFile};
use anyhow::{bail, Context, Result};
use flate2::read::ZlibDecoder;
use std::collections::{HashMap, VecDeque};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

const EWF_MAGIC: &[u8] = b"EVF\x09\x0d\x0a\xff\x00";
const LVF_MAGIC: &[u8] = b"LVF\x09\x0d\x0a\xff\x00";
const CACHE_CHUNKS: usize = 8;
/// P12/H-44: the chunk cache is also capped by retained bytes, so a large
/// declared chunk cannot pin 8 × 64 MiB outside `--max-memory` accounting.
/// 256 KiB keeps the historical 8 × 32 KiB working set unchanged.
const CACHE_BYTES: usize = 256 * 1024;
/// Hard cap on a declared EWF chunk (H-11).  Real images use 32 KiB or 64 KiB.
const MAX_EWF_CHUNK: u64 = 64 * 1024 * 1024;

#[derive(Debug, Clone)]
struct ChunkRef {
    segment: usize,
    offset: u64,
    compressed: bool,
    /// Logical chunk index, used to size the final (partial) chunk.
    index: usize,
}

#[derive(Default)]
struct Cache {
    order: VecDeque<usize>,
    data: HashMap<usize, Arc<Vec<u8>>>,
    /// Sum of `data` value lengths, so eviction can enforce a byte cap.
    bytes: usize,
}

impl Cache {
    /// P12/H-44: evict while the cache would exceed either the chunk count or
    /// the byte cap, then always retain the new chunk. A chunk larger than the
    /// byte cap is therefore held alone instead of evicting itself in a loop.
    fn insert(&mut self, index: usize, data: Arc<Vec<u8>>) {
        let len = data.len();
        while !self.order.is_empty() {
            let incoming = if self.data.contains_key(&index) {
                0
            } else {
                len
            };
            let fits = self.order.len() < CACHE_CHUNKS
                && self.bytes.saturating_add(incoming) <= CACHE_BYTES;
            if fits {
                break;
            }
            if let Some(old) = self.order.pop_front() {
                if let Some(removed) = self.data.remove(&old) {
                    self.bytes = self.bytes.saturating_sub(removed.len());
                }
            }
        }
        if self.data.insert(index, data).is_none() {
            self.bytes = self.bytes.saturating_add(len);
        }
        self.order.push_back(index);
    }
}

/// A read-only, multi-segment EWF-E01 image.
pub struct E01Image {
    files: Vec<RawFile>,
    paths: Vec<PathBuf>,
    chunks: Vec<ChunkRef>,
    chunk_size: usize,
    len: u64,
    cache: Mutex<Cache>,
    on_read_error: OnReadError,
    unreadable: RegionLog,
}

impl E01Image {
    /// Open the segment set that starts at (or contains) `path`.
    pub fn open(path: &Path) -> Result<Self> {
        Self::open_with(
            path,
            OnReadError::ZeroFill,
            Arc::new(Mutex::new(Vec::new())),
        )
    }

    /// Open with control over unreadable-chunk handling (H-22).
    pub fn open_with(
        path: &Path,
        on_read_error: OnReadError,
        unreadable: RegionLog,
    ) -> Result<Self> {
        let paths = segment_paths(path)?;
        let mut opened = Vec::with_capacity(paths.len());

        for (index, p) in paths.iter().enumerate() {
            let file = RawFile::open(p)?;
            let header = read_vec_at(&file, 0, 13)?;
            if header.starts_with(LVF_MAGIC) {
                bail!("logical evidence files (.L01) are not supported");
            }
            if !header.starts_with(EWF_MAGIC) {
                bail!("'{}' is not an EWF-E01 segment", p.display());
            }
            if header.get(8).copied() != Some(1)
                || le_u16(&header, 11, "EWF header terminator")? != 0
            {
                bail!("'{}' has an unsupported EWF header", p.display());
            }
            let number = le_u16(&header, 9, "EWF segment number")?;
            let (chunks, chunk_size, media_len) = parse_sections(&file, index)?;
            opened.push((
                number,
                index,
                p.clone(),
                file,
                chunks,
                chunk_size,
                media_len,
            ));
        }

        opened.sort_by_key(|item| item.0);
        for pair in opened.windows(2) {
            if let [first, second] = pair {
                if first.0 == second.0 {
                    bail!("duplicate EWF segment number {}", first.0);
                }
            }
        }
        let positions: HashMap<usize, usize> = opened
            .iter()
            .enumerate()
            .map(|(new, item)| (item.1, new))
            .collect();

        let mut files = Vec::with_capacity(opened.len());
        let mut source_paths = Vec::with_capacity(opened.len());
        let mut chunks = Vec::new();
        let mut chunk_size = 0usize;
        let mut len = 0u64;
        for (_, old_index, path, file, mut seg_chunks, seg_chunk_size, seg_len) in opened {
            let segment = *positions
                .get(&old_index)
                .context("EWF segment index was lost")?;
            for chunk in &mut seg_chunks {
                chunk.segment = segment;
            }
            if seg_chunk_size != 0 {
                if chunk_size != 0 && chunk_size != seg_chunk_size {
                    bail!("EWF segments disagree on chunk size");
                }
                chunk_size = seg_chunk_size;
            }
            if seg_len != 0 {
                if len != 0 && len != seg_len {
                    bail!("EWF segments disagree on media size");
                }
                len = seg_len;
            }
            source_paths.push(path);
            files.push(file);
            chunks.extend(seg_chunks);
        }

        if chunk_size == 0 {
            bail!("EWF image does not declare a chunk size");
        }
        if (chunk_size as u64) > MAX_EWF_CHUNK {
            bail!("EWF chunk size {chunk_size} exceeds the {MAX_EWF_CHUNK}-byte limit");
        }
        if len == 0 {
            bail!("EWF image does not declare a media size");
        }
        for (index, chunk) in chunks.iter_mut().enumerate() {
            chunk.index = index;
        }
        let expected = len.div_ceil(chunk_size as u64) as usize;
        if chunks.len() < expected {
            bail!(
                "EWF image declares {} chunks but only {} table entries were found",
                expected,
                chunks.len()
            );
        }
        if chunks.len() > expected {
            bail!(
                "EWF image declares {expected} chunks but its tables contain {} entries",
                chunks.len()
            );
        }

        Ok(Self {
            files,
            paths: source_paths,
            chunks,
            chunk_size,
            len,
            cache: Mutex::new(Cache::default()),
            on_read_error,
            unreadable,
        })
    }

    /// Backing files tracked for source-change detection.
    pub(crate) fn source_paths(&self) -> Vec<PathBuf> {
        self.paths.clone()
    }

    fn chunk(&self, index: usize) -> Result<Arc<Vec<u8>>> {
        {
            let cache = self
                .cache
                .lock()
                .map_err(|_| anyhow::anyhow!("EWF chunk cache is poisoned"))?;
            if let Some(data) = cache.data.get(&index) {
                return Ok(Arc::clone(data));
            }
        }

        let reference = self
            .chunks
            .get(index)
            .with_context(|| format!("EWF chunk {index} is missing"))?;
        let bytes = self.load_chunk(reference)?;
        let data = Arc::new(bytes);

        let mut cache = self
            .cache
            .lock()
            .map_err(|_| anyhow::anyhow!("EWF chunk cache is poisoned"))?;
        cache.insert(index, Arc::clone(&data));
        Ok(data)
    }

    /// Logical byte length of `reference`, accounting for a short final chunk.
    fn chunk_len(&self, reference: &ChunkRef) -> usize {
        let full = self.chunk_size as u64;
        let start = reference.index as u64 * full;
        (self.len.saturating_sub(start)).min(full) as usize
    }

    fn load_chunk(&self, reference: &ChunkRef) -> Result<Vec<u8>> {
        let file = self.files.get(reference.segment).with_context(|| {
            format!(
                "EWF segment {} is missing from the loaded image",
                reference.segment
            )
        })?;
        let available = file.len().saturating_sub(reference.offset);
        let expected = self.chunk_len(reference);
        let chunk_start = reference.index as u64 * self.chunk_size as u64;

        let allocate = |bytes: usize| -> Result<Vec<u8>> {
            let mut out = Vec::new();
            out.try_reserve_exact(bytes)
                .context("EWF chunk allocation failed")?;
            out.resize(bytes, 0);
            Ok(out)
        };

        if reference.compressed {
            if available < 2 {
                return self.unreadable_or_bail(
                    chunk_start,
                    expected as u64,
                    "EWF compressed chunk is truncated",
                    format!(
                        "EWF compressed chunk at byte {} is truncated",
                        reference.offset
                    ),
                );
            }
            let mut out = allocate(expected)?;
            let mut decoder = ZlibDecoder::new(EwfChunkReader {
                file,
                offset: reference.offset,
                end: file.len(),
            })
            .take(expected as u64);
            let mut filled = 0usize;
            while filled < expected {
                let target = out.get_mut(filled..).ok_or_else(|| {
                    io::Error::new(io::ErrorKind::InvalidData, "EWF decode buffer")
                })?;
                match decoder.read(target) {
                    Ok(0) => break,
                    Ok(n) => filled += n,
                    Err(e) => {
                        return self.unreadable_or_bail(
                            chunk_start,
                            expected as u64,
                            "cannot decompress EWF chunk",
                            format!(
                                "cannot decompress EWF chunk at byte {}: {e}",
                                reference.offset
                            ),
                        );
                    }
                }
            }
            if filled < expected {
                self.record_short_tail(chunk_start, filled, expected, reference)?;
            }
            Ok(out)
        } else {
            // A final chunk may be stored short (its checksum then covers only
            // the real bytes) or padded to the full chunk size (some writers,
            // and our fixtures, checksum the full chunk).  Accept either.
            let mut candidates = vec![expected];
            if self.chunk_size != expected {
                candidates.push(self.chunk_size);
            }
            for stored_len in candidates {
                let want = stored_len as u64 + 4;
                if available < want {
                    continue;
                }
                let raw = read_vec_at(file, reference.offset, want as usize)?;
                let stored_bytes = raw
                    .get(..stored_len)
                    .with_context(|| format!("short EWF chunk at byte {}", reference.offset))?;
                let stored = adler32(stored_bytes);
                let checksum = le_u32(&raw, stored_len, "EWF chunk checksum")?;
                if stored == checksum {
                    let mut out = allocate(expected)?;
                    let copy = expected.min(stored_len);
                    let destination = out.get_mut(..copy).ok_or_else(|| {
                        io::Error::new(io::ErrorKind::InvalidData, "EWF decode buffer")
                    })?;
                    let source = raw.get(..copy).ok_or_else(|| {
                        io::Error::new(io::ErrorKind::InvalidData, "short EWF chunk")
                    })?;
                    destination.copy_from_slice(source);
                    return Ok(out);
                }
            }
            self.unreadable_or_bail(
                chunk_start,
                expected as u64,
                "checksum mismatch in EWF chunk",
                format!(
                    "checksum mismatch in EWF chunk at byte {}",
                    reference.offset
                ),
            )
        }
    }

    /// Record the zero-filled tail of a compressed chunk that ended early.
    ///
    /// The decoded prefix is kept; the policy decides whether the run aborts
    /// or the tail is recorded and zero-filled (H-36).
    fn record_short_tail(
        &self,
        chunk_start: u64,
        filled: usize,
        expected: usize,
        reference: &ChunkRef,
    ) -> Result<()> {
        let tail_offset = chunk_start
            .checked_add(filled as u64)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "EWF chunk range"))?;
        let tail_len = (expected - filled) as u64;
        let key = "EWF compressed chunk ended early";
        let detail = format!(
            "EWF compressed chunk at byte {} produced {filled} of {expected} bytes",
            reference.offset
        );
        record_unreadable_detail(&self.unreadable, tail_offset, tail_len, key, Some(&detail));
        if self.on_read_error == OnReadError::Abort {
            bail!(detail);
        }
        Ok(())
    }

    /// Apply the configured `--on-read-error` policy for an unreadable chunk.
    fn unreadable_or_bail(
        &self,
        offset: u64,
        len: u64,
        key: &str,
        detail: String,
    ) -> Result<Vec<u8>> {
        record_unreadable_detail(&self.unreadable, offset, len, key, Some(&detail));
        match self.on_read_error {
            OnReadError::Abort => bail!(detail),
            OnReadError::ZeroFill | OnReadError::Skip => {
                let mut out = Vec::new();
                out.try_reserve_exact(len as usize)
                    .context("EWF zero-fill allocation failed")?;
                out.resize(len as usize, 0);
                Ok(out)
            }
        }
    }
}

impl ImageSource for E01Image {
    fn len(&self) -> u64 {
        self.len
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
        if offset >= self.len || buf.is_empty() {
            return Ok(0);
        }
        let chunk_size = self.chunk_size as u64;
        let mut done = 0usize;
        while done < buf.len() {
            let pos = offset + done as u64;
            if pos >= self.len {
                break;
            }
            let index = (pos / chunk_size) as usize;
            let within = (pos % chunk_size) as usize;
            let chunk = self
                .chunk(index)
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?;
            let n = (chunk.len() - within).min(buf.len() - done);
            let end = done
                .checked_add(n)
                .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "EWF read range"))?;
            let destination = buf.get_mut(done..end).ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidData, "EWF read destination")
            })?;
            let chunk_end = within
                .checked_add(n)
                .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "EWF chunk range"))?;
            let source = chunk
                .get(within..chunk_end)
                .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "EWF chunk slice"))?;
            destination.copy_from_slice(source);
            done += n;
        }
        Ok(done)
    }
}

/// Streams one compressed chunk without loading the rest of its segment.
struct EwfChunkReader<'a> {
    file: &'a RawFile,
    offset: u64,
    end: u64,
}

impl Read for EwfChunkReader<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() || self.offset >= self.end {
            return Ok(0);
        }
        let want = (self.end - self.offset).min(buf.len() as u64) as usize;
        let target = buf
            .get_mut(..want)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "EWF chunk read buffer"))?;
        let n = self.file.read_at(self.offset, target)?;
        self.offset += n as u64;
        Ok(n)
    }
}

fn parse_sections(file: &RawFile, segment: usize) -> Result<(Vec<ChunkRef>, usize, u64)> {
    let file_len = file.len();
    let mut pos = 13u64;
    let mut chunks = Vec::new();
    let mut chunk_size = 0usize;
    let mut media_len = 0u64;

    while let Some(descriptor_end) = pos.checked_add(76) {
        if descriptor_end > file_len {
            break;
        }
        let descriptor = read_vec_at(file, pos, 76)?;
        let name = descriptor
            .get(..16)
            .with_context(|| format!("short EWF section descriptor at byte {pos}"))?;
        let kind = section_name(name);
        let next = le_u64(&descriptor, 16, "EWF section link")?;
        let size = le_u64(&descriptor, 24, "EWF section size")?;
        let data_offset = descriptor_end;

        if matches!(kind.as_str(), "volume" | "data" | "disk") {
            let want = (size.min(1052) as usize).max(24);
            let data = read_vec_at(file, data_offset, want)?;
            let sectors_per_chunk = le_u32(&data, 8, "EWF sectors per chunk")?;
            let bytes_per_sector = le_u32(&data, 12, "EWF bytes per sector")?;
            if bytes_per_sector != 0
                && (!bytes_per_sector.is_power_of_two()
                    || !(128..=65_536).contains(&bytes_per_sector))
            {
                bail!("implausible EWF bytes per sector {bytes_per_sector}");
            }
            if sectors_per_chunk != 0 && bytes_per_sector != 0 {
                let bytes = (sectors_per_chunk as u64)
                    .checked_mul(bytes_per_sector as u64)
                    .context("EWF chunk size overflow")?;
                let bytes =
                    usize::try_from(bytes).context("EWF chunk size exceeds address space")?;
                if chunk_size != 0 && chunk_size != bytes {
                    bail!("EWF sections disagree on chunk size");
                }
                chunk_size = bytes;
            }
            let sectors = if data.len() >= 24 {
                le_u64(&data, 16, "EWF sector count")?
            } else {
                u64::from(le_u32(&data, 16, "EWF sector count")?)
            };
            if sectors != 0 {
                let bytes = sectors
                    .checked_mul(bytes_per_sector as u64)
                    .context("EWF media size overflow")?;
                if media_len != 0 && media_len != bytes {
                    bail!("EWF sections disagree on media size");
                }
                media_len = bytes;
            }
        }

        if kind == "table" {
            let header = read_vec_at(file, data_offset, 24)?;
            let count = le_u32(&header, 0, "EWF table entry count")? as usize;
            let base = le_u64(&header, 8, "EWF table base offset")?;
            if count != 0 {
                let entries_offset = data_offset
                    .checked_add(24)
                    .context("EWF table offset overflow")?;
                let entries_len = count.checked_mul(4).context("EWF table size overflow")?;
                if entries_offset
                    .checked_add(entries_len as u64)
                    .context("EWF table range overflow")?
                    > file_len
                {
                    bail!("EWF table lies past the end of the segment");
                }
                let entries = read_vec_at(file, entries_offset, entries_len)?;
                for i in 0..count {
                    let raw = le_u32(&entries, i * 4, "EWF table entry")?;
                    let compressed = (raw & 0x8000_0000) != 0;
                    let relative = u64::from(raw & 0x7fff_ffff);
                    let offset = base
                        .checked_add(relative)
                        .context("EWF chunk offset overflow")?;
                    if offset >= file_len {
                        bail!("EWF chunk offset {offset} lies past the segment end");
                    }
                    chunks.push(ChunkRef {
                        segment,
                        offset,
                        compressed,
                        index: 0, // assigned after all segments are merged
                    });
                }
            }
        }

        let Some(next_end) = next.checked_add(76) else {
            break;
        };
        if kind == "done" || next <= pos || next_end > file_len {
            break;
        }
        pos = next;
    }

    if chunks.is_empty() {
        bail!("EWF segment contains no data table");
    }
    Ok((chunks, chunk_size, media_len))
}

fn section_name(raw: &[u8]) -> String {
    let end = raw.iter().position(|b| *b == 0).unwrap_or(raw.len());
    let name = raw.get(..end).unwrap_or(raw);
    String::from_utf8_lossy(name).trim().to_ascii_lowercase()
}

fn segment_paths(path: &Path) -> Result<Vec<PathBuf>> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .context("E01 image needs a three-character segment extension")?;
    if ext.len() != 3 {
        bail!(
            "E01 image '{}' needs an extension such as .E01",
            path.display()
        );
    }
    let prefix = &ext[..1];
    let number = base36_decode(&ext[1..])
        .with_context(|| format!("invalid EWF segment extension '.{ext}'"))?;
    if number == 0 {
        bail!("EWF segment numbers start at 01");
    }

    let mut paths = Vec::new();
    let mut n = number;
    loop {
        let candidate = path.with_extension(format!("{prefix}{}", base36_encode(n)?));
        if !candidate.is_file() {
            break;
        }
        paths.push(candidate);
        if n == 1 {
            break;
        }
        n -= 1;
    }
    paths.reverse();

    let mut n = number + 1;
    loop {
        let candidate = path.with_extension(format!("{prefix}{}", base36_encode(n)?));
        if !candidate.is_file() {
            break;
        }
        paths.push(candidate);
        n += 1;
    }
    Ok(paths)
}

fn base36_decode(text: &str) -> Option<u32> {
    let bytes = text.as_bytes();
    if bytes.len() != 2 {
        return None;
    }
    let mut value = 0u32;
    for b in bytes {
        let digit = match b {
            b'0'..=b'9' => u32::from(b - b'0'),
            b'a'..=b'z' => u32::from(b - b'a') + 10,
            b'A'..=b'Z' => u32::from(b - b'A') + 10,
            _ => return None,
        };
        value = value.checked_mul(36)?.checked_add(digit)?;
    }
    Some(value)
}

fn base36_encode(value: u32) -> Result<String> {
    const DIGITS: &[u8; 36] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ";
    if value > 35 * 36 + 35 {
        bail!("EWF segment number {value} exceeds the two-character extension limit");
    }
    let high = *DIGITS
        .get((value / 36) as usize)
        .context("EWF segment number digit out of range")?;
    let low = *DIGITS
        .get((value % 36) as usize)
        .context("EWF segment number digit out of range")?;
    Ok(format!("{}{}", high as char, low as char))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chunk(len: usize) -> Arc<Vec<u8>> {
        Arc::new(vec![0u8; len])
    }

    #[test]
    fn cache_keeps_eight_32k_chunks() {
        // P12/H-44: real E01 chunks are 32 KiB, so the historical working set
        // (8 chunks, 256 KiB) must be unchanged by the byte cap.
        let mut cache = Cache::default();
        for index in 0..CACHE_CHUNKS {
            cache.insert(index, chunk(32 * 1024));
        }
        assert_eq!(cache.order.len(), CACHE_CHUNKS);
        assert_eq!(cache.data.len(), CACHE_CHUNKS);
        assert_eq!(cache.bytes, CACHE_BYTES);
        cache.insert(CACHE_CHUNKS, chunk(32 * 1024));
        assert_eq!(cache.order.len(), CACHE_CHUNKS);
        assert_eq!(cache.data.len(), CACHE_CHUNKS);
        assert!(!cache.data.contains_key(&0), "oldest chunk must be evicted");
        assert_eq!(cache.bytes, CACHE_BYTES);
    }

    #[test]
    fn cache_retains_one_oversized_chunk() {
        // P12/H-44: 8 x 64 MiB was the review's worst case. A chunk larger
        // than the byte cap is retained alone, never in an eviction loop.
        let mut cache = Cache::default();
        cache.insert(0, chunk(4 * 1024 * 1024));
        assert_eq!(cache.order.len(), 1);
        assert!(cache.data.contains_key(&0));
        assert_eq!(cache.bytes, 4 * 1024 * 1024);
        cache.insert(1, chunk(4 * 1024 * 1024));
        assert_eq!(cache.order.len(), 1);
        assert!(cache.data.contains_key(&1));
        assert_eq!(cache.bytes, 4 * 1024 * 1024);
    }

    #[test]
    fn cache_evicts_a_large_chunk_before_a_small_one() {
        let mut cache = Cache::default();
        cache.insert(0, chunk(4 * 1024 * 1024));
        cache.insert(1, chunk(32 * 1024));
        assert!(!cache.data.contains_key(&0));
        assert!(cache.data.contains_key(&1));
        assert_eq!(cache.bytes, 32 * 1024);
    }
}
