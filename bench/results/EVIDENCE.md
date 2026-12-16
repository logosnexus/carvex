# Evidence manifest (H-32)

This file is the SHA-256 manifest for artefacts cited by
`docs/VALIDATION.md`. It was generated on 2026-11-22 by hashing the
files listed below; no lockbox dataset, lockbox result, benchmark or
published figure was regenerated. Historical figures without a retained
raw artefact are listed at the end as **author-reported** and are labelled
that way in `docs/VALIDATION.md`.

## Bundle

- Archive: `bench/results/evidence-bundle-0.0.2.tar.gz`
- Archive SHA-256: `f73b6cc4774666026fa965f1b8af793501615ae515ee71644743c116097ae485`
- Manifest: `bench/results/EVIDENCE.sha256`
- Manifest SHA-256: `520799483d4edb3d4a5a75883eb403fdc47ef48edd8d27340d7d916987d95879`
- Verification: extract the archive into an empty directory, then run
  `sha256sum -c bench/results/EVIDENCE.sha256` from that directory. All 47
  listed files were verified this way before the bundle was committed.
- The `dist/` rows below describe the historical 0.0.2 binaries captured in
  this bundle. The repository no longer has a `dist/` directory: the in-tree
  binaries were removed by D-146 and purged from the git history by D-148, so
  this bundle is the only copy of those two files.
- The 1.8 GiB lockbox dataset is **not** bundled; its `SHA256SUMS` and
  `lockbox.json` are bundled, along with the one-shot execution results.

Status values: `in-tree + bundle` means a tracked file that is also in the
archive; `bundle (ignored source)` means a locally retained artefact whose
source path is ignored by `.gitignore`; `public API + bundle` means a saved
public GitHub API response; `reconstructed + bundle` means a document
reconstruction, not an independent observation.

## Artefacts

| Path | VALIDATION § | SHA-256 | Status | Note |
|---|---|---|---|---|
| `bench/foremost.conf` | 1 | `e10ca71ce85afb5d718744366ba58b1216af98cebbc1b6b7847948a077044074` | in-tree + bundle | frozen tool config |
| `bench/lockbox.log` | 6 | `1847ca67280795e5522047346f8b00af6c82c9754be4d1ae61a01ebd45beaeb2` | reconstructed + bundle | RECONSTRUCTED from VALIDATION.md; not independently observed |
| `bench/lockbox/SHA256SUMS` | 1, 6 | `baf5285510eb88bb1508f59ed09793852990a853cbc1a6070f3a8686d7e33b2d` | bundle (ignored source) | frozen dataset checksum file; digest matches VALIDATION |
| `bench/lockbox/lockbox.json` | 1, 6 | `050e2af14c1a3ef4e36c47e08bf09127a7e4734af3948cb9cda6e6826786b50e` | bundle (ignored source) | frozen dataset manifest; digest matches VALIDATION |
| `bench/results/baseline-v0.1/SHA256SUMS` | 7 | `e7e554ab5d490f88986476674aa9707b2a72098dc4ea6a11df05b32b67ec382f` | in-tree + bundle | frozen baseline checksum file |
| `bench/results/baseline-v0.1/results.json` | 7 | `4abb48a661cfbe50d850d02149d852845987c85e8cd1177f7ce92b879e434a2e` | in-tree + bundle | frozen baseline figures |
| `bench/results/cfreds/SHA256SUMS` | 7 | `9f1ed6df18c4205bc673e3bf176682f4430cdd33eb1504415d4456a6bf07fea8` | in-tree + bundle | frozen CFReDS checksum file |
| `bench/results/cfreds/cfreds-raw-report.json` | 7 | `ef6b343d64b1e491653a0f94b6234e5a5a00f8831b9dff16162615ec4b1f0598` | in-tree + bundle | CFReDS raw-mode figures |
| `bench/results/cfreds/cfreds-report.csv` | 7 | `4d1a197f88f1e8a08d475b549876b009427b80a595eee911018484d8a041af47` | in-tree + bundle | CFReDS comparison rows |
| `bench/results/cfreds/cfreds-report.json` | 7 | `6f0865237d2fc41a6a8ef3fe0b98c81aab9a06f355655c9be18bc2de812f31a7` | in-tree + bundle | CFReDS comparison figures |
| `bench/results/ci_jobs_44548142275.json` | 3 | `76d13bcfbcd16fbe0fce513514b008a11dedf7fa304ea358de09932a142fc446` | public API + bundle | public GitHub API job observations |
| `bench/results/ci_jobs_45035152791.json` | 3 | `9812f248beb36fede6f5f27d7a4ba896a22406ffc8ea5f16312a0e57abc5d042` | public API + bundle | public GitHub API job observations |
| `bench/results/ci_run_44548142275.json` | 3 | `7125a0a2c481042cf08c7b191a65a8383e1259443a8e0090fcf51dec9e21980d` | public API + bundle | public GitHub API run observation |
| `bench/results/ci_run_45035152791.json` | 3 | `628cac65f8abf38de3ea6999cbe74d716fdf869413d17c9565443b9a66484f1f` | public API + bundle | public GitHub API run observation |
| `bench/results/coverage/coverage.log` | 5 | `09d40d4e0285f71b8c9af18ea79d774c66e9d8f2e06f3d5ce66c56f2b2702494` | bundle (ignored source) | latest committed coverage gate log |
| `bench/results/coverage/lcov.info` | 5 | `8516dfe0e87147f8a9f10e30bc4d592e1596c99639d473ce59dda48579bc5ef7` | bundle (ignored source) | latest committed coverage report |
| `bench/results/d1_fragment_profile.json` | 2, 8 | `7fa231a53be4cef5302b60a8a6ef6c97aa9cc923af220beb61871b5b69d8125d` | in-tree + bundle | B-06 development profile |
| `bench/results/final-run.log` | 7 | `e171c0f40a5c4b4e4bb22a00c69591bd18a78b538c89ba7587a567983ba8e10b` | bundle (ignored source) | frozen final run log |
| `bench/results/final/BENCHMARK.md` | 7 | `a7e13289f128cc4fe0fa0fbae493068ce5c66b628b3939475efd494661acb30d` | in-tree + bundle | frozen published report |
| `bench/results/final/SHA256SUMS` | 7 | `33df24bab7f1f30854e7a8454befe9dd5c2c2b9645ee568241db8be80d9341e2` | in-tree + bundle | frozen 0.0.1 result checksum file |
| `bench/results/final/results.csv` | 7 | `a7cfa3264484d54648d1f84c73deb0aa2bb400ed21be13554eee620c8eda44ef` | in-tree + bundle | frozen published rows |
| `bench/results/final/results.json` | 7 | `4abb48a661cfbe50d850d02149d852845987c85e8cd1177f7ce92b879e434a2e` | in-tree + bundle | frozen published figures |
| `bench/results/full-0.0.2/BENCHMARK.md` | 7 | `4ff54877bbedc3bffb2cdfa45e8381f014edca0b2b4e7c3b6b64ba02292ccaa3` | bundle (ignored source) | generated dev report |
| `bench/results/full-0.0.2/SHA256SUMS` | 7 | `07384b9530100370854024b6f4e965bdf12a2d31fa33e937f443ce2064dd4f78` | bundle (ignored source) | result checksum file; digest matches VALIDATION |
| `bench/results/full-0.0.2/results.csv` | 7 | `7f0a2acc3df84c5d6f20d28ea9a533810a11dcdbae6bcc1e16e5e360d3d10ef9` | bundle (ignored source) | 60 run rows |
| `bench/results/full-0.0.2/results.json` | 7 | `75dc8eda02f3acde44f0ad5af0f94c73d44f67d3f97897bd8687bb0b29fcf0df` | bundle (ignored source) | full dev benchmark table |
| `bench/results/full-run.log` | 7 | `09b0ae6949044682971ecd1719ca3c1e6d22d14476f81fbb3be0625eaa9b199b` | bundle (ignored source) | full dev execution log |
| `bench/results/gate_h29.log` | 2 | `f2518c785cf3481ff3b89a0c54c040fc82817de39667f32220a5ab9038ada075` | bundle (ignored source) | H-29 gate log; copied from the recorded local path |
| `bench/results/gate_h30_final.log` | 2, 4 | `7455d2910113c1227e2daca6c7e3323b8687794cd318fd0f2b8fd0045e22ada4` | bundle (ignored source) | H-30 full gate log; copied from the recorded local path |
| `bench/results/gate_h31_final.log` | 2 | `1ac9f1e221fa47e98017e77d1db3c20e5141cc4e48900928c2d142ae3402f580` | bundle (ignored source) | H-31 full gate log; copied from the recorded local path |
| `bench/results/lockbox-run.log` | 6 | `59832355c9a3975262d42f1cc30279ec8dbf0b8693eecc4dfaec7dc5053731ec` | bundle (ignored source) | one-shot execution log |
| `bench/results/lockbox-v1/BENCHMARK.md` | 6 | `c538aafef128a991fd602d4b0dedfdf3ff87b25d6dcd2075ffa177136fb87d42` | bundle (ignored source) | generated lockbox report |
| `bench/results/lockbox-v1/DATASET_SHA256SUMS` | 6 | `baf5285510eb88bb1508f59ed09793852990a853cbc1a6070f3a8686d7e33b2d` | bundle (ignored source) | copy of frozen dataset checksum file |
| `bench/results/lockbox-v1/SHA256SUMS` | 6 | `2de8360e603f0678ee0507b363f2f37ed8b0635fb614dedbaf1ca6746186246b` | bundle (ignored source) | result checksum file; digest matches VALIDATION |
| `bench/results/lockbox-v1/results.csv` | 6 | `3952cfc1c68230eb43edc55ff7617370244af8d612a86c3842202cef4a4b1354` | bundle (ignored source) | 100 run rows |
| `bench/results/lockbox-v1/results.json` | 6 | `10a9c6ba968a569d16dd326b83664f3883779f583714aed7626e9df2c8b1d139` | bundle (ignored source) | pooled lockbox table |
| `bench/results/perf_h29.log` | 2 | `a5d02c55ad8760665d30f69b21b23ce1dabb63d79319a11559d1bbab51e59152` | bundle (ignored source) | H-29 perf log; copied from the recorded local path |
| `bench/results/status_red_before_docs.txt` | 2 | `b2516e08c968a28bafd6d6440929af71d8cb07a49358b65d3d4dba06289494da` | bundle (ignored source) | H-31 red control before reconciliation |
| `bench/results/status_red_wrong_label.txt` | 2 | `791b851727a7c9a6c79b4d70766e39eed8d9f01ed390e6ffda8ce055b22c8396` | bundle (ignored source) | H-31 red control with a deliberately wrong label |
| `bench/scalpel.conf` | 1 | `9c55a406f8911167c912b790c06fcb1c54247b59b32fecc4ef541c466df653e0` | in-tree + bundle | frozen tool config |
| `dist/lazare-linux-x86_64` | 1 | `88977851a9516acc65667ddb202cb5616e634c91457e838041ba7332030e8da5` | bundle (historical) | 0.0.2 Linux binary captured before the 0.0.3 release; in-tree `dist/` removed (D-146) |
| `dist/lazare-windows-x86_64.exe` | 1 | `1f6adbb2787fd9d26c13707ebae961ff44d94d27607d687961338d5552d3fd01` | bundle (historical) | 0.0.2 Windows binary captured before the 0.0.3 release; historical packaged execution never claimed |
| `docs/BENCHMARK_PROTOCOL.md` | 1 | `44bcc5c066e95326ab418635731ff5c09edaf683c669da2586c2c34cf9ed30f2` | in-tree + bundle | protocol and freeze |
| `docs/baseline/harness_repro_v0.0.2.txt` | 2 | `40d41c4f4c79b47be368b5fdf1e9010f7a97357e3baaf03dabff0f68f99c1b01` | in-tree + bundle | X01-X24 control output |
| `docs/baseline/jpeg_splice_v0.0.2.txt` | 2 | `f8fdbf8397f352d3d3a08b877badd251c0e6d9692037e77a78b392cff265ca3b` | in-tree + bundle | H-18 4,000-pair property output |
| `docs/baseline/repro_v0.0.1.txt` | 2 | `728fd6faaaeda0dac01b9a1cc5af94dee5637dc200ba97815e7778a4c23b1e3d` | in-tree + bundle | red baseline |
| `scripts/repro_xfail.txt` | 2 | `2561a764b20e141a319455fc1ce0b09a27996134dc00d1e24963ef94f5f7e739` | in-tree + bundle | xfail control list |

## Artefacts not retained

| Cited artefact / figure | VALIDATION § | SHA-256 | Label | Reason |
|---|---|---|---|---|
| `bench/results/fuzz/*.log` for the 18,520,025 and 235,272 historical executions | 4 | — | **author-reported** | The original fuzz logs were overwritten by later gate runs; current ignored logs are freshly generated and do not describe those runs. The H-30 and H-31 full-gate logs above do back their own execution counts. |
| Historical coverage percentages 69.72%, 68.51%, 67.50% and 63.42% | 5 | — | **author-reported** | The original lcov files were overwritten; only the latest `lcov.info` and gate logs are retained. |
| Early 80-test count and 0-vulnerability/91-crate audit summary | 2 | — | **author-reported** | No raw gate or audit log from that early run was retained. The 134-test count and H-30/H-31 gate results are backed by the gate logs above. |
| Remote GitHub Actions failure causes | 3 | — | **author-reported / not observed** | Public job metadata was retained, but the log endpoint returned `403 Must have admin rights to Repository.` No cause is claimed. |

No digest in this manifest was invented: every hash was computed from the
bundled file, and the quoted lockbox, full-benchmark, protocol, config and
dist digests in `docs/VALIDATION.md` were checked against those computed
values before this file was written.
