# CarveX documentation

> **Canonical source:** <https://github.com/logosnexus/carvex>
>
> **Release:** 0.3.2
>
> **Audience:** forensic examiners, incident responders, researchers, and
> engineers who need to recover or validate files from disk images.

This page is the documentation map. If you are new to CarveX, start with the
[README](../README.md) and the [quick start](QUICKSTART.md). If this is your
first installation, use the [installation guide](INSTALL.md).

## Start here

| I want to… | Read |
|---|---|
| Install CarveX on Linux, macOS or Windows | [Installation guide](INSTALL.md) |
| Recover deleted files from an image for the first time | [Quick start](QUICKSTART.md) |
| Look up a command, flag, or exit code | [README command reference](../README.md#command-reference) |
| Understand the report format | [README: reports](../README.md#reports-and-evidence-integrity) and [`report.schema.json`](report.schema.json) |
| Reproduce the published benchmark | [Benchmark protocol](BENCHMARK_PROTOCOL.md) and [`bench/results/final/BENCHMARK.md`](../bench/results/final/BENCHMARK.md) |
| Test against the NIST CFReDS dataset | [CFReDS guide](CFREDS.md) |
| Understand the architecture | [Architecture](ARCHITECTURE.md) |
| Review the evidence behind a claim | [Technical report](REPORT.md) and [validation evidence](VALIDATION.md) |
| Contribute code, tests, or documentation | [`CONTRIBUTING.md`](../CONTRIBUTING.md) and [documentation style](STYLE.md) |

## Documentation map

CarveX follows the [Diátaxis](https://diataxis.fr/) documentation model:
tutorials teach, how-to guides solve a task, reference describes the system, and
explanation provides context and rationale.

### Tutorials

| Document | What it teaches |
|---|---|
| [Quick start](QUICKSTART.md) | A safe first recovery: verify the image, inspect it, scan it, review the report, and verify the output. |
| [README quick start](../README.md#quick-start) | The shortest copy-paste path for an experienced user. |

### How-to guides

| Document | Task |
|---|---|
| [Installation](INSTALL.md) | Install release archives or the `.deb` on Linux, macOS or Windows; verify checksums, attestations and the toolchain. |
| [CFReDS dataset](CFREDS.md) | Download, verify, and scan the NIST CFReDS Data Leakage Case images. |
| [Performance measurement](PERFORMANCE.md) | Reproduce Part O throughput and memory measurements without changing output identity. |

### Reference

| Document | Contents |
|---|---|
| [README command reference](../README.md#command-reference) | Subcommands, key options, examples, and exit codes. |
| [README appendix](../README.md#appendix-all-carvex-scan-options) | The complete `carvex scan` option table, generated from `carvex scan --help`. |
| [Architecture](ARCHITECTURE.md) | Modules, invariants, parallelism, error handling, and extension points. |
| [Dependencies](DEPENDENCIES.md) | Runtime and development crates, licences, and supply-chain controls. |
| [`report.schema.json`](report.schema.json) | Published JSON report schema. |
| [UI reference](UI.md) | Exact terminal layout, colours, streams, and `--json` shape. |

Run `carvex --help` or `carvex <command> --help` for the authoritative CLI text
of the installed version.

### Explanation

| Document | Question it answers |
|---|---|
| [Technical report](REPORT.md) | Why CarveX is designed this way, what was measured, and what the limits are. |
| [Decisions](DECISIONS.md) | Why a particular default, format, or trade-off was chosen. |
| [Benchmark protocol](BENCHMARK_PROTOCOL.md) | How the published benchmark was frozen and executed. |
| [Validation evidence](VALIDATION.md) | Which commands were run and which artefacts support the claims. |

### Project records and internal material

These files are maintained for contributors, reviewers, and audit trails. They
are not the best starting point for users.

| Document | Status |
|---|---|
| [`CHANGELOG.md`](../CHANGELOG.md) | Release history and behaviour changes. |
| [`docs/PROGRESS.md`](PROGRESS.md) | Engineering progress log with dated evidence. |
| [`docs/REVIEW_RESPONSE.md`](REVIEW_RESPONSE.md) | Response to external review findings. |
| [`docs/guide.md`](guide.md) | Internal agent/engineering harness; not user documentation. |
| `docs/harness-*.md` and `docs/addition-harness-*.md` | Archived review harnesses; historical context. |
| [`bench/results/EVIDENCE.md`](../bench/results/EVIDENCE.md) | SHA-256 manifest for validation artefacts. |

Some documents are **frozen evidence**. Their published figures are not updated
when the tool changes; newer results are added as dated sections instead. The
[technical report](REPORT.md), [benchmark protocol](BENCHMARK_PROTOCOL.md), and
[validation evidence](VALIDATION.md) state their own version and date.

## Reading on GitHub or GitManual

[GitManual](https://gitmanual.com/logosnexus/carvex) reads a repository's root
README and setup files to produce an installation manual. CarveX therefore
keeps the setup path in three self-contained places:

1. [README](../README.md) — project overview, install summary, and command reference.
2. [Installation guide](INSTALL.md) — platform-specific prerequisites and verification.
3. [Quick start](QUICKSTART.md) — the first end-to-end recovery.

All commands are written to be copied exactly. They do not depend on a
particular hosting site. The canonical, versioned source remains
<https://github.com/logosnexus/carvex>; relative links resolve from the page's
own directory, and the root README resolves from the repository root.

## Documentation standards

The rules for writing and reviewing documentation are in
[`docs/STYLE.md`](STYLE.md). In short:

- Lead with the task; keep the first screen useful.
- Every number must be reproducible or cite its source.
- Use relative links for repository files and absolute links for external sites.
- Keep generated blocks generated: run `python3 bench/render_docs.py --write`
  after changing CLI help, and never edit the README flag table by hand.
- Preserve frozen evidence. Add a dated section instead of rewriting history.

## Getting help

- **Bug or unexpected result:** open an issue with the CarveX version, platform,
  command, and a minimal fixture or reproduction steps.
- **Security issue:** follow [`SECURITY.md`](../SECURITY.md); do not open a
  public issue for an unpatched vulnerability.
- **Contribution:** read [`CONTRIBUTING.md`](../CONTRIBUTING.md) and
  [`docs/STYLE.md`](STYLE.md).
