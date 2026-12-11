//! H-55: hostile EWF-E01 metadata is bounded and `assign_stored_lengths`
//! stops scanning every section boundary for every chunk.
//!
//! The fixtures follow C.8 `mk_hostile_e01.py`: all table entries point at the
//! last byte of the file, so the pre-H-55 linear boundary search visits every
//! padding descriptor for every chunk.

use carvex::image::{ContainerLimits, E01Image, OnReadError};
use carvex::io::ImageSource;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const SPC: u32 = 64;
const BPS: u32 = 512;
const VOL_LEN: usize = 1052;

fn le32(buf: &mut [u8], off: usize, value: u32) {
    buf[off..off + 4].copy_from_slice(&value.to_le_bytes());
}

fn le64(buf: &mut [u8], off: usize, value: u64) {
    buf[off..off + 8].copy_from_slice(&value.to_le_bytes());
}

fn descriptor(out: &mut Vec<u8>, name: &[u8], next: u64, size: u64) {
    let mut desc = [0u8; 76];
    desc[..name.len()].copy_from_slice(name);
    desc[16..24].copy_from_slice(&next.to_le_bytes());
    desc[24..32].copy_from_slice(&size.to_le_bytes());
    out.extend_from_slice(&desc);
}

fn hostile_e01(dir: &Path, name: &str, chunks: usize, sections: usize) -> PathBuf {
    let table_len = 24 + 4 * chunks + 4;
    let pos_vol = 13usize;
    let pos_tab = pos_vol + 76 + VOL_LEN;
    let pos_pad = pos_tab + 76 + table_len;
    let pos_done = pos_pad + 76 * sections;
    let total = pos_done + 76;
    let mut out = Vec::with_capacity(total);
    out.extend_from_slice(b"EVF\x09\x0d\x0a\xff\x00\x01\x00\x00\x00\x00");
    descriptor(&mut out, b"volume", pos_tab as u64, (76 + VOL_LEN) as u64);
    let mut volume = vec![0u8; VOL_LEN];
    le32(&mut volume, 4, u32::try_from(chunks).unwrap());
    le32(&mut volume, 8, SPC);
    le32(&mut volume, 12, BPS);
    le64(&mut volume, 16, chunks as u64 * u64::from(SPC));
    out.extend_from_slice(&volume);
    descriptor(&mut out, b"table", pos_pad as u64, (76 + table_len) as u64);
    let mut header = vec![0u8; 24];
    le32(&mut header, 0, u32::try_from(chunks).unwrap());
    le64(&mut header, 8, 0);
    out.extend_from_slice(&header);
    for _ in 0..chunks {
        out.extend_from_slice(&u32::try_from(total - 1).unwrap().to_le_bytes());
    }
    out.extend_from_slice(&[0u8; 4]);
    for index in 0..sections {
        let pos = pos_pad + 76 * index;
        descriptor(&mut out, b"pad", (pos + 76) as u64, 76);
    }
    descriptor(&mut out, b"done", pos_done as u64, 76);
    assert_eq!(out.len(), total, "hostile fixture layout");
    let path = dir.join(name);
    fs::write(&path, &out).unwrap();
    path
}

fn tmp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("carvex_h55_{name}_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn best_open(path: &Path) -> Duration {
    let mut best = Duration::MAX;
    for _ in 0..2 {
        let started = Instant::now();
        let image = E01Image::open(path).expect("open hostile E01");
        assert!(image.len() > 0, "the fixture declares media sectors");
        best = best.min(started.elapsed());
    }
    best
}

/// H-55 red test: with 4x the chunks and 4x the sections the linear scan costs
/// 16x; after `partition_point` it stays near 4x. Pre-H-55 this reports a
/// ratio around 16 and fails the 6x limit.
#[test]
fn h55_hostile_open_is_not_quadratic() {
    let dir = tmp_dir("ratio");
    let small = hostile_e01(&dir, "small.E01", 20_000, 2_000);
    let large = hostile_e01(&dir, "large.E01", 80_000, 8_000);
    let t_small = best_open(&small);
    let t_large = best_open(&large);
    let ratio = t_large.as_secs_f64() / t_small.as_secs_f64().max(0.001);
    eprintln!("H-55 hostile open: small {t_small:?}, large {t_large:?}, ratio {ratio:.2}");
    assert!(
        ratio <= 6.0,
        "hostile E01 open is not linear: {t_small:?} -> {t_large:?} (ratio {ratio:.2})"
    );
    let _ = fs::remove_dir_all(&dir);
}

fn open_error(path: &Path, limits: &ContainerLimits) -> String {
    match E01Image::open_with_limits(
        path,
        OnReadError::ZeroFill,
        Arc::new(Mutex::new(Vec::new())),
        limits,
    ) {
        Ok(_) => panic!("expected the open to fail"),
        Err(err) => format!("{err:#}"),
    }
}

/// H-55: the chunk table is charged to the container budget before it is
/// built, and an explicit section cap is enforced.
#[test]
fn h55_container_limits_reject_oversized_metadata() {
    let dir = tmp_dir("limits");
    let chunks = hostile_e01(&dir, "chunks.E01", 1_000_000, 10);
    let limits = ContainerLimits {
        max_sections: 1 << 20,
        max_bytes: 16 * 1024 * 1024,
        stop: None,
    };
    let text = open_error(&chunks, &limits);
    assert!(
        text.contains("--max-memory"),
        "expected a budget error, got: {text}"
    );

    let sections = hostile_e01(&dir, "sections.E01", 100, 11);
    let limits = ContainerLimits {
        max_sections: 10,
        max_bytes: 0,
        stop: None,
    };
    let text = open_error(&sections, &limits);
    assert!(
        text.contains("more than 10 sections"),
        "expected a section-cap error, got: {text}"
    );
    let _ = fs::remove_dir_all(&dir);
}

/// H-55: opening cooperates with the interrupt/time-budget check.
#[test]
fn h55_container_stop_interrupts_opening() {
    let dir = tmp_dir("stop");
    let path = hostile_e01(&dir, "stop.E01", 80_000, 8_000);
    let limits = ContainerLimits {
        max_sections: 1 << 20,
        max_bytes: 0,
        stop: Some(Box::new(|| true)),
    };
    let started = Instant::now();
    let text = open_error(&path, &limits);
    assert!(text.contains("interrupted"), "unexpected error: {text}");
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "stop took {:?}",
        started.elapsed()
    );
    let _ = fs::remove_dir_all(&dir);
}
