# Installation

This page installs CarveX 0.3.1 on Linux or Windows x86_64, verifies the
download, and builds from source when a prebuilt binary is not suitable.

> **Canonical source:** <https://github.com/logosnexus/carvex>
>
> **Release:** 0.3.1
>
> **Audience:** forensic examiners, incident responders, and engineers setting
> up a workstation or an analysis VM.

## 1. Choose a package

| Platform | File | Requirements |
|---|---|---|
| Linux x86_64 | [`dist/carvex-linux-x86_64`](../dist/carvex-linux-x86_64) | glibc 2.34 or newer |
| Windows x86_64 | [`dist/carvex-windows-x86_64.exe`](../dist/carvex-windows-x86_64.exe) | 64-bit Windows |
| Checksums | [`dist/SHA256SUMS`](../dist/SHA256SUMS) | SHA-256 |

The Linux binary is a stripped, glibc-linked PIE
(`x86_64-unknown-linux-gnu`). It is **not** a static musl binary. A musl build
from the same release line was measured but is not shipped because it failed
the X23/R5 performance controls; see [`dist/README.md`](../dist/README.md).

Only Linux and Windows x86_64 binaries are shipped. Other platforms can build
from source, but they are not covered by the release binaries. CI also runs the
test suite on macOS.

## 2. Verify the download

### Linux verification

Run these commands from the repository root:

```bash
(cd dist && sha256sum -c SHA256SUMS)
```

Every line must end in `OK`. Then make the binary executable:

```bash
chmod +x dist/carvex-linux-x86_64
./dist/carvex-linux-x86_64 --version
# carvex 0.3.1
```

### Windows PowerShell verification

Run these commands from the repository root:

```powershell
Get-FileHash .\dist\carvex-windows-x86_64.exe -Algorithm SHA256
```

Compare the value with the matching line in `dist/SHA256SUMS`. Then run:

```powershell
.\dist\carvex-windows-x86_64.exe --version
# carvex 0.3.1
```

The executable is unsigned. If SmartScreen warns, verify the SHA-256 before
choosing to run it.

## 3. Install on `PATH` (optional)

### Linux installation

```bash
sudo install -m 0755 dist/carvex-linux-x86_64 /usr/local/bin/carvex
carvex --version
```

To install for one user instead:

```bash
install -m 0755 dist/carvex-linux-x86_64 "$HOME/.local/bin/carvex"
```

Ensure `$HOME/.local/bin` is on `PATH`.

### Windows installation

Create a tools directory, copy the executable there, and add that directory to
`PATH`:

```powershell
New-Item -ItemType Directory -Force "$HOME\bin" | Out-Null
Copy-Item .\dist\carvex-windows-x86_64.exe "$HOME\bin\carvex.exe"
$env:Path += ";$HOME\bin"
carvex --version
```

For a persistent user setting, update the user `Path` and open a new terminal:

```powershell
$userPath = [Environment]::GetEnvironmentVariable("Path", "User")
[Environment]::SetEnvironmentVariable("Path", "$userPath;$HOME\bin", "User")
```

## 4. Build from source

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

## 5. Verify the installation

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

## 6. Troubleshooting

| Symptom | Cause and remedy |
|---|---|
| `GLIBC_2.34 not found` | The prebuilt Linux binary needs glibc 2.34+. Build from source on the older system. |
| `Permission denied` | Run `chmod +x dist/carvex-linux-x86_64`, or install it with `install -m 0755`. |
| SmartScreen warning on Windows | The executable is unsigned. Verify `SHA256SUMS` and confirm the source. |
| `cannot open image` | Check the path and read permissions. CarveX opens images read-only; it never repairs a missing permission by writing. |
| Raw device access fails on Windows | Use an elevated shell and the `\\.\PhysicalDriveN` or `\\.\E:` path. Real-device validation is still limited; see the README limitations. |
| Output directory not empty | Choose an empty directory or pass `--force` only when you intend to add files to an existing output set. |

## 7. Next steps

- [Quick start](QUICKSTART.md) — a safe first recovery.
- [README command reference](../README.md#command-reference) — subcommands,
  options and exit codes.
- [Documentation hub](README.md) — the full documentation map.
- [CFReDS guide](CFREDS.md) — download and scan the NIST test images.
