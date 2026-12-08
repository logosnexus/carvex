# Part O performance engineering protocol (H-46)

This page defines how CarveX measures the Part O throughput work. It is an
engineering protocol for regressions, not the research benchmark protocol of
`docs/BENCHMARK_PROTOCOL.md` (that page describes the thesis comparison and is
not modified by Part O). Absolute seconds never gate anything here; counters,
ratios and output identity do.

## 1. Identity first

Every performance result is preceded by an output-identity check. CarveX is a
forensic tool: a faster scan that writes different bytes is a correctness bug,
not a result.

- `DeletedImage.e01` (the supplied benchmark image) and its raw twin
  `DeletedImage.raw` produce 254 files with the order-independent tree digest
  `6b40d71666f165cc20e02d37d4d84671470243c985890cf1d245be6ec6316c64` in
  `--mode raw --no-fs` for 1 and 2 threads.
- The synthetic truncated-candidate fixture (`bench/perf/mk_trunc.py 64 20`)
  produces 40 files; its digest is pinned with the fixture in
  `bench/perf/thresholds_o.toml`.
- The digest is SHA-256 over `name NUL sha256(content) LF` for every output
  file, sorted by name. It covers names **and** bytes, independent of directory
  order. `scripts/perf_gate_o.py --self-check` exercises this function.
- A digest mismatch makes the run exit 1 ("not a performance result").
- Other configurations (option matrix) have their own pinned digests in the
  harness; a Part O change must keep every one of them.

## 2. Counters before clocks

The hard gates are deterministic:

| Counter | How it is observed |
|---|---|
| image bytes read ÷ logical size | `bench/perf/strace_reads.py` (`pread64` on the image descriptor), or the library-level counting source in `tests/read_amplification.rs` |
| E01 container bytes read ÷ container size | the same, on the E01 descriptor |
| E01 container reads | `pread64` call count |
| peak `VmHWM` | polled from `/proc/<pid>/status` by `bench/perf/bench_o.py`, never `ru_maxrss` |
| output identity | the tree digest above |

Wall time is a **ratio inside one interleaved session** against the parent
binary built from `8d98a3c`; it is advisory in CI and hard only with
`--strict` on a machine the operator names as quiet. The same binary differs
by ≈ 20 % between sessions on one machine, so seconds are never compared across
sessions and never committed as thresholds.

## 3. Scenarios

Run by `scripts/perf_gate_o.py`:

| Scenario | Image | Args | Hard gates |
|---|---|---|---|
| `O-SYNTH` | generated `mk_trunc.py 64 20` | `--mode raw --no-fs --threads 1` | read ratio (≤ 1.25× + K × 256 KiB), `VmHWM`, digest |
| `O-RAW-T1` | `DeletedImage.raw` | same, 1 thread | read ratio ≤ 1.25×, `VmHWM` ≤ 32 MiB, digest |
| `O-E01-T1` | `DeletedImage.e01` | same, 1 thread | container ratio ≤ 5× (H-47) then ≤ 1.25× (H-49), `VmHWM`, digest |
| `O-E01-T2` | `DeletedImage.e01` | same, 2 threads | identity and `VmHWM` ≤ 96 MiB |

`O-SYNTH` needs no evidence image and runs on every gate. The image scenarios
print `SKIP: image not available` when neither `CARVEX_BENCH_E01` nor
`--image` is set; `--require` turns that skip into a failure. The 67 MB image
and its 250 MB raw twin stay outside the repository.

## 4. Evidence image

| Item | Value |
|---|---|
| `DeletedImage.e01` SHA-256 | `8b6f9937118e52edf4f49b422d4c1f7cb795d5fb259a69f1cdf400e1d56c0aa5` |
| Format | EWF v1, one segment, 7,985 chunks × 32,768 B, logical 261,628,416 B |
| Raw twin SHA-256 | `9a416974637b00dc0163b868a83b4651eb07f0f083e4584a325cb9c5ae84199b` |
| Raw twin MD5 | `d33df908cf6a678a93c970930c978ad1` (equals the container's `x_hash`) |
| Derivation | `python3 bench/perf/e01raw.py DeletedImage.e01 DeletedImage.raw --expect-e01-sha256 … --expect-raw-sha256 …` |

`bench/perf/e01raw.py` verifies the container hash before writing and the raw
hash before returning success. `bench/perf/bench_o.py` verifies the image hash
before every benchmark when `--expect-sha256` is given.

## 5. Machine and sessions

Baseline recorded on 2026-12-08:

| Component | Value |
|---|---|
| CPU / cores | AMD Ryzen 7 PRO 6850U, 4 vCPU |
| RAM | 5.9 GiB |
| OS / file system | Linux 6.19.14+kali-amd64, ext4 on `/dev/sda1`; benchmark outputs under `target/perf-o*` (never tmpfs) |
| rustc | 1.100.0 |
| Python / Pillow | 3.13.12 / 12.3.0 (the fixture encoder version matters; see below) |
| Parent binary | `8d98a3c`, release `--locked`, SHA-256 `a3ad016c5c64fb3a6ce313f981c29ae7b074963388600f502d4d694c55fed4ef` |

The baseline counters and ratios are in
`bench/perf/baseline-8d98a3c-deletedimage.json`. They reproduce harness A.6.4
for `8d98a3c`: raw 21.179×, E01 21.134× (168,745 `pread64` calls) and synthetic
48.187×.

### Synthetic fixture encoder pin

`mk_trunc.py` uses Pillow to encode the truncated JPEG/PNG heads. Harness run C
pinned fixture SHA-256 `a98712942c7043326c93ec51917c2bf3e0dd34b0eb884b22be8440c14d7a2deb`
and output digest `d6f4379f…` with its Pillow build; this machine with Pillow
12.3.0 and Python 3.13 regenerates SHA-256
`0f9e0de56b2ad9d0ccdb71ca2479888fd7e90bc7401506eae20e1c67050d9aff` and output
digest `8c9d5607…`. Both are pinned separately in `thresholds_o.toml`. When
the generated fixture hash differs from the pinned local one, the gate keeps
enforcing the read ratio and requires A/B identity but prints a `WARN` instead
of comparing to a foreign digest. Rebuild the fixture only on a hash match; a
different encoder is not a performance result.

## 6. Interleaving and the baseline file

`scripts/perf_gate_o.py --baseline-binary B --carvex C` runs B and C
alternately (rule 2). Counters are read from C only; wall speed-up is
`median(B) / median(C)`. Without `--baseline-binary`, CI gates the counters and
identity against `thresholds_o.toml`; the committed baseline file is the
reference, never a seconds threshold. `bench/perf/perf_gate.py`,
`bench/perf/thresholds.toml` and `bench/perf/baseline-0.2.0.json` are frozen
(D-96) and are not read or edited by Part O.

## 7. Reproducing a measurement

```bash
# optional: put the evidence image outside the repository
export CARVEX_BENCH_E01=/path/to/DeletedImage.e01

cargo build --release --locked
python3 scripts/perf_gate_o.py --carvex target/release/carvex --self-check

# A/B against the parent (build 8d98a3c separately), all scenarios:
python3 scripts/perf_gate_o.py \
  --baseline-binary /path/to/8d98a3c/carvex \
  --carvex target/release/carvex --image "$CARVEX_BENCH_E01"
```

Do not run a benchmark during a build or another benchmark. Do not compare
seconds across sessions. Do not tune on the evidence image; the synthetic
fixture and the corpus exist for that.
