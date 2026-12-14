# Installation

This page installs CarveX 0.3.2 from the GitHub release assets, verifies the
download, and builds from source when a prebuilt archive is not suitable.

> **Canonical source:** <https://github.com/logosnexus/carvex>
>
> **Release:** 0.3.2
>
> **Audience:** forensic examiners, incident responders, and engineers setting
> up a workstation or an analysis VM.

## 1. Choose a package

Each release publishes six archives, a Debian package, `SHA256SUMS` and
`install.sh`. Unix archives contain `carvex`, `README.md`, `LICENSE` and
`CHANGELOG.md`; the Windows archive contains `carvex.exe` and the same
documents.

| Target | Runtime | Archive |
|---|---|---|
| `x86_64-unknown-linux-gnu` | glibc 2.28 or newer | `carvex-0.3.2-x86_64-unknown-linux-gnu.tar.gz` |
| `x86_64-unknown-linux-musl` | static, no libc requirement | `carvex-0.3.2-x86_64-unknown-linux-musl.tar.gz` |
| `aarch64-unknown-linux-musl` | static, ARM64 Linux | `carvex-0.3.2-aarch64-unknown-linux-musl.tar.gz` |
| `x86_64-pc-windows-msvc` | 64-bit Windows | `carvex-0.3.2-x86_64-pc-windows-msvc.zip` |
| `aarch64-apple-darwin` | macOS 11+ on Apple silicon | `carvex-0.3.2-aarch64-apple-darwin.tar.gz` |
| `x86_64-apple-darwin` | macOS 11+ on Intel | `carvex-0.3.2-x86_64-apple-darwin.tar.gz` |
| Debian `amd64` | Debian/Ubuntu, no runtime dependencies | `carvex_0.3.2-1_amd64.deb` |

The musl archives are the default for x86_64 Linux. They are fully static and
do not depend on the host glibc. The gnu archive is linked against glibc 2.28
and uses the system allocator; choose it only when a dynamically linked glibc
binary is required. All Linux release builds use runtime CPU feature detection
and are not compiled with `-C target-cpu=native`.

The repository also commits `dist/carvex-linux-x86_64` and
`dist/carvex-windows-x86_64.exe` as CI evidence. Those files are **not** the
release archives: the committed Linux binary is glibc-linked and needs glibc
2.34. Use the release assets for installation.

## 2. Install with the release installer (Linux and macOS)

The installer detects the operating system and architecture, downloads the
matching archive, verifies it against the release `SHA256SUMS`, checks
`carvex --version`, and installs to `$HOME/.local/bin`.

```bash
curl -fsSLO https://raw.githubusercontent.com/logosnexus/carvex/v0.3.2/install.sh
less install.sh
CARVEX_VERSION=0.3.2 bash install.sh
carvex --version
# carvex 0.3.2
```

Useful settings:

| Variable | Meaning |
|---|---|
| `CARVEX_VERSION` | Version to install without the leading `v`; defaults to the latest release. |
| `CARVEX_LIBC` | `musl` (default) or `gnu` on x86_64 Linux. ARM64 Linux always uses musl. |
| `CARVEX_INSTALL_DIR` | Destination directory, default `$HOME/.local/bin`. |
| `CARVEX_VERIFY_ATTESTATION=1` | Also verify the GitHub build attestation with `gh attestation verify`. |

If `$HOME/.local/bin` is not on `PATH`, add it in your shell profile. For a
system-wide install, run the installer with
`CARVEX_INSTALL_DIR=/usr/local/bin` and appropriate permissions, or use the
manual `install` commands below.

## 3. Install manually

### Linux and macOS

Set the archive name for the host, then download the archive and checksums from
the release:

```bash
version=0.3.2
target=x86_64-unknown-linux-musl   # or x86_64-unknown-linux-gnu
archive="carvex-$version-$target.tar.gz"
base="https://github.com/logosnexus/carvex/releases/download/v$version"
curl -fsSLO "$base/$archive"
curl -fsSLO "$base/SHA256SUMS"
```

Verify the one archive against the checksum file:

```bash
grep "  $archive\$" SHA256SUMS | sha256sum -c -
```

On macOS `sha256sum` is usually absent; use `shasum` instead:

```bash
grep "  $archive\$" SHA256SUMS | shasum -a 256 -c -
```

Optionally verify the build provenance with an authenticated GitHub CLI:

```bash
gh attestation verify "$archive" --repo logosnexus/carvex
```

Extract and install:

```bash
tar -xzf "$archive"
sudo install -m 0755 carvex /usr/local/bin/carvex
carvex --version
# carvex 0.3.2
```

### Windows PowerShell

Download `carvex-0.3.2-x86_64-pc-windows-msvc.zip` and `SHA256SUMS` from the
release page, then compare the hash before extracting:

```powershell
$archive = "carvex-0.3.2-x86_64-pc-windows-msvc.zip"
$expected = (Select-String -Path .\SHA256SUMS -Pattern "  $archive$").Line.Split()[0]
$actual = (Get-FileHash .\$archive -Algorithm SHA256).Hash.ToLower()
if ($actual -ne $expected) { throw "checksum mismatch" }
Expand-Archive .\$archive -DestinationPath .\carvex
.\carvex\carvex.exe --version
# carvex 0.3.2
```

To install for the current user:

```powershell
New-Item -ItemType Directory -Force "$HOME\bin" | Out-Null
Copy-Item .\carvex\carvex.exe "$HOME\bin\carvex.exe"
$env:Path += ";$HOME\bin"
carvex --version
```

For a persistent setting, add `$HOME\bin` to the user `Path` and open a new
terminal. The executable is unsigned; if SmartScreen warns, verify the SHA-256
and the source before running it.

### Debian and Ubuntu

Download the `.deb` and `SHA256SUMS`, verify the checksum, then install:

```bash
version=0.3.2
base="https://github.com/logosnexus/carvex/releases/download/v$version"
deb="carvex_${version}-1_amd64.deb"
curl -fsSLO "$base/$deb"
curl -fsSLO "$base/SHA256SUMS"
grep "  $deb\$" SHA256SUMS | sha256sum -c -
sudo apt install "./$deb"
carvex --version
# carvex 0.3.2
```

The package installs `/usr/bin/carvex` plus the README and copyright under
`/usr/share/doc/carvex/`. Its binary is static and declares no runtime
dependencies.

### `cargo binstall`

`Cargo.toml` carries `[package.metadata.binstall]` entries for the same release
archives. The crate is not yet published on crates.io, so `cargo binstall
carvex` will use these entries once that publication exists; until then use the
installer or build from source.

The compile fallback is disabled, so `cargo binstall` succeeds only when it can
download and verify a matching published archive.

## 4. Verify the installation

```bash
carvex --version
carvex scan --help
```

Inspect a known image before scanning evidence:

```bash
carvex info /path/to/test-image.img
```

A supported filesystem is reported with its partition offset, cluster geometry
and free extents. An unsupported or unparsable image still scans with `raw`
when that mode is selected, but `info` will say what was detected.

## 5. Build from source

CarveX requires Rust 1.85 or newer (MSRV). The repository's
`rust-toolchain.toml` pins Rust 1.100.0 for reproducible build, test and lint.

```bash
git clone https://github.com/logosnexus/carvex.git
cd carvex
cargo build --release --locked
./target/release/carvex --version
```

Install the binary into Cargo's bin directory:

```bash
cargo install --path . --locked
carvex --version
```

### Static musl build

The release workflow uses `cargo-zigbuild` so the C dependency of the musl
allocator is compiled with Zig:

```bash
python3 -m venv zigbuild-venv
zigbuild-venv/bin/python -m pip install "cargo-zigbuild==0.25.0" "ziglang==0.15.1"
rustup target add x86_64-unknown-linux-musl
CARGO_ZIGBUILD_PYTHON_PATH="$PWD/zigbuild-venv/bin/python" \
  zigbuild-venv/bin/cargo-zigbuild zigbuild --release --locked \
  --target x86_64-unknown-linux-musl
file target/x86_64-unknown-linux-musl/release/carvex
```

Alternatively, install `musl-tools` and set the C compiler explicitly:

```bash
rustup target add x86_64-unknown-linux-musl
CC_x86_64_unknown_linux_musl=musl-gcc \
  cargo build --release --locked --target x86_64-unknown-linux-musl
```

The musl build uses `mimalloc`; the glibc and Windows builds use the platform
allocator.

### Development and test prerequisites

- Python 3 for `bench/` and `scripts/`.
- `ntfs-3g` on Linux for NTFS fixtures.
- Pillow is optional; the Part O performance check and some benchmark helpers
  use it when installed.

Run the test suite and the release gate from the repository root:

```bash
cargo test --all-features --locked
bash scripts/gate.sh
```

## 6. Troubleshooting

| Symptom | Cause and remedy |
|---|---|
| `GLIBC_2.28 not found` (or newer) | Use the static `x86_64-unknown-linux-musl` archive, or build from source on the older system. |
| `Permission denied` | Make the binary executable with `chmod +x carvex`, or install it with `install -m 0755`. |
| `carvex: command not found` | Add the install directory (`$HOME/.local/bin` by default) to `PATH`. |
| macOS refuses to open a browser-downloaded binary | Remove the quarantine attribute with `xattr -d com.apple.quarantine carvex`, or install with `curl` and `install.sh`. |
| SmartScreen warning on Windows | The executable is unsigned. Verify `SHA256SUMS` and the source before running it. |
| Checksum mismatch | Delete the download and retry from the release URL. Do not run a mismatched archive. |
| `cannot open image` | Check the path and read permissions. CarveX opens images read-only; it never repairs a missing permission by writing. |
| Raw device access fails on Windows | Use an elevated shell and the `\\.\PhysicalDriveN` or `\\.\E:` path. Real-device validation is still limited; see the README limitations. |
| Output directory not empty | Choose an empty directory or pass `--force` only when you intend to add files to an existing output set. |

## 7. Next steps

- [Quick start](QUICKSTART.md) — a safe first recovery.
- [README command reference](../README.md#command-reference) — subcommands,
  options and exit codes.
- [Documentation hub](README.md) — the full documentation map.
- [CFReDS guide](CFREDS.md) — download and scan the NIST test images.
