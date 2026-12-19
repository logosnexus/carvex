//! D-153: Volume Shadow Copy catalog, store lists and snapshot reads.

use super::*;
use crate::io::tests::MemSource;

const VOLUME: usize = 1 << 20;
const CATALOG: u64 = 0x8000;

struct Vol(Vec<u8>);

impl VolumeBytes for Vol {
    fn read(&self, offset: u64, len: usize) -> Option<Vec<u8>> {
        let start = usize::try_from(offset).ok()?;
        self.0
            .get(start..start.checked_add(len)?)
            .map(<[u8]>::to_vec)
    }

    fn len(&self) -> u64 {
        self.0.len() as u64
    }
}

fn limits() -> VssLimits {
    VssLimits {
        max_catalog_blocks: 8,
        max_stores: 8,
        max_descriptors: 1 << 16,
    }
}

fn put(v: &mut [u8], at: u64, bytes: &[u8]) {
    let at = at as usize;
    v[at..at + bytes.len()].copy_from_slice(bytes);
}

fn block_head(v: &mut [u8], at: u64, kind: u32) {
    put(v, at, &VSS_ID);
    put(v, at + 16, &1u32.to_le_bytes());
    put(v, at + 20, &kind.to_le_bytes());
}

/// One store: its creation time, where its block list goes, and descriptors
/// as (original, relative, stored, flags, bitmap).
struct StoreSpec {
    created: u64,
    list_at: u64,
    descriptors: Vec<(u64, u64, u64, u32, u32)>,
}

/// A volume whose blocks hold `b'N'`, with a VSS catalog for `stores`.
fn volume(stores: &[StoreSpec]) -> Vec<u8> {
    let mut v = vec![b'N'; VOLUME];
    v[0x1E00..0x2000].fill(0);
    block_head(&mut v, 0x1E00, 1);
    put(&mut v, 0x1E00 + 48, &CATALOG.to_le_bytes());
    v[CATALOG as usize..(CATALOG + BLOCK) as usize].fill(0);
    block_head(&mut v, CATALOG, 2);
    for (i, store) in stores.iter().enumerate() {
        let id = [i as u8 + 1; 16];
        let e2 = CATALOG + 128 + (2 * i as u64) * 128;
        put(&mut v, e2, &2u64.to_le_bytes());
        put(&mut v, e2 + 8, &(VOLUME as u64).to_le_bytes());
        put(&mut v, e2 + 16, &id);
        put(&mut v, e2 + 48, &store.created.to_le_bytes());
        let e3 = e2 + 128;
        put(&mut v, e3, &3u64.to_le_bytes());
        put(&mut v, e3 + 8, &store.list_at.to_le_bytes());
        put(&mut v, e3 + 16, &id);
        v[store.list_at as usize..(store.list_at + BLOCK) as usize].fill(0);
        block_head(&mut v, store.list_at, 3);
        for (j, d) in store.descriptors.iter().enumerate() {
            let at = store.list_at + 128 + 32 * j as u64;
            put(&mut v, at, &d.0.to_le_bytes());
            put(&mut v, at + 8, &d.1.to_le_bytes());
            put(&mut v, at + 16, &d.2.to_le_bytes());
            put(&mut v, at + 24, &d.3.to_le_bytes());
            put(&mut v, at + 28, &d.4.to_le_bytes());
        }
    }
    v
}

// D-153: a changed block reads back from the store copy, and a range that
// crosses into an unchanged block is split between the two.
#[test]
fn a_snapshot_reads_the_old_copy_of_a_changed_block() {
    let stores = [StoreSpec {
        created: 10,
        list_at: 0x10000,
        descriptors: vec![(0x20000, 0x20000, 0x80000, 0, 0)],
    }];
    let mut v = volume(&stores);
    v[0x80000..0x84000].fill(b'O');
    let (stores, stats) = read_stores(&Vol(v.clone()), &limits());
    assert_eq!(stats.stores, 1);
    let view = SnapshotView::new(&stores, 0, VOLUME as u64);
    assert_eq!(view.locate(0x20005), Some((0x80005, BLOCK - 5)));
    assert_eq!(view.locate(0x30000), Some((0x30000, BLOCK)));
    let ranges = view.map_range(0x23000, 0x2000).unwrap();
    assert_eq!(ranges, vec![(0x83000, 0x1000), (0x24000, 0x1000)]);

    let base = MemSource::new(v);
    let source = SnapshotSource {
        view,
        base: &base,
        volume_offset: 0,
    };
    let mut buf = [0u8; 8];
    source.read_at(0x23FFC, &mut buf).unwrap();
    assert_eq!(&buf, b"OOOONNNN");
}

// D-153: an older snapshot reads a block it did not copy through the newer
// stores, because the block changed again after the newer snapshot.
#[test]
fn an_older_snapshot_reads_through_newer_stores() {
    let stores = [
        StoreSpec {
            created: 10,
            list_at: 0x10000,
            descriptors: vec![],
        },
        StoreSpec {
            created: 20,
            list_at: 0x14000,
            descriptors: vec![(0x20000, 0x20000, 0x80000, 0, 0)],
        },
    ];
    let v = volume(&stores);
    let (stores, _) = read_stores(&Vol(v), &limits());
    assert_eq!(stores.len(), 2);
    assert!(stores[0].created < stores[1].created);
    let oldest = SnapshotView::new(&stores, 0, VOLUME as u64);
    assert_eq!(oldest.locate(0x20000), Some((0x80000, BLOCK)));
}

// D-153: a forwarder sends the read to another block of the next layer.
#[test]
fn a_forwarder_follows_the_block_it_names() {
    let stores = [
        StoreSpec {
            created: 10,
            list_at: 0x10000,
            descriptors: vec![(0x20000, 0x28000, 0, FLAG_FORWARDER, 0)],
        },
        StoreSpec {
            created: 20,
            list_at: 0x14000,
            descriptors: vec![(0x28000, 0x28000, 0x90000, 0, 0)],
        },
    ];
    let (stores, _) = read_stores(&Vol(volume(&stores)), &limits());
    let oldest = SnapshotView::new(&stores, 0, VOLUME as u64);
    assert_eq!(oldest.locate(0x20010), Some((0x90010, BLOCK - 0x10)));
}

// D-153: an overlay supplies only the sectors its bitmap marks.
#[test]
fn an_overlay_supplies_only_marked_sectors() {
    let stores = [StoreSpec {
        created: 10,
        list_at: 0x10000,
        descriptors: vec![(0x20000, 0x20000, 0xA0000, FLAG_OVERLAY, 0b10)],
    }];
    let (stores, _) = read_stores(&Vol(volume(&stores)), &limits());
    let view = SnapshotView::new(&stores, 0, VOLUME as u64);
    assert_eq!(view.locate(0x20000), Some((0x20000, 512)));
    assert_eq!(view.locate(0x20200), Some((0xA0200, 512)));
}

// D-153: a volume with no VSS header has no stores, and a catalog that loops
// back on itself ends.
#[test]
fn no_header_or_a_looping_catalog_yields_no_stores() {
    let (stores, _) = read_stores(&Vol(vec![0u8; VOLUME]), &limits());
    assert!(stores.is_empty());
    let mut v = volume(&[]);
    put(&mut v, CATALOG + 40, &CATALOG.to_le_bytes());
    let (stores, stats) = read_stores(&Vol(v), &limits());
    assert!(stores.is_empty());
    assert!(!stats.limited);
}

// D-153: the descriptor budget is reported.
#[test]
fn the_descriptor_bound_is_reported() {
    let stores = [StoreSpec {
        created: 10,
        list_at: 0x10000,
        descriptors: (0..10)
            .map(|i| (0x20000 + i * BLOCK, 0, 0x80000 + i * BLOCK, 0, 0))
            .collect(),
    }];
    let tight = VssLimits {
        max_descriptors: 4,
        ..limits()
    };
    let (stores, stats) = read_stores(&Vol(volume(&stores)), &tight);
    assert_eq!(stats.descriptors, 4);
    assert!(stats.limited);
    assert_eq!(stores[0].blocks.len(), 4);
}

// D-213 (Low 10): a descriptor whose stored copy lies past the volume is
// dropped, so the block reads from the current volume.
#[test]
fn d213_a_stored_copy_outside_the_volume_is_ignored() {
    let stores = [StoreSpec {
        created: 10,
        list_at: 0x10000,
        descriptors: vec![
            (0x20000, 0x20000, VOLUME as u64, 0, 0),
            (0x24000, 0x24000, 0x80000, 0, 0),
        ],
    }];
    let v = volume(&stores);
    let (stores, _) = read_stores(&Vol(v), &limits());
    let view = SnapshotView::new(&stores, 0, VOLUME as u64);
    assert_eq!(view.locate(0x20000), Some((0x20000, BLOCK)));
    assert_eq!(view.locate(0x24000), Some((0x80000, BLOCK)));
}
