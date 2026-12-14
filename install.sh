#!/usr/bin/env bash
# Install a prebuilt CarveX archive for the current Linux or macOS host.
#
# Usage:
#   ./install.sh
#   CARVEX_VERSION=0.3.2 ./install.sh
#   CARVEX_LIBC=gnu ./install.sh          # Linux x86_64 only; glibc 2.28+
#   CARVEX_INSTALL_DIR="$HOME/bin" ./install.sh
#
# Release assets are verified against the published SHA256SUMS before the
# binary is installed. Windows users should download the .zip release archive.
set -euo pipefail

REPO="${CARVEX_REPO:-logosnexus/carvex}"
VERSION="${CARVEX_VERSION:-}"
INSTALL_DIR="${CARVEX_INSTALL_DIR:-$HOME/.local/bin}"
VERIFY_ATTESTATION="${CARVEX_VERIFY_ATTESTATION:-0}"

die() {
    printf 'install.sh: %s\n' "$*" >&2
    exit 1
}

need() {
    command -v "$1" >/dev/null 2>&1 || die "required command not found: $1"
}

sha256_file() {
    if command -v sha256sum >/dev/null 2>&1; then
        sha256sum "$1" | awk '{print $1}'
    elif command -v shasum >/dev/null 2>&1; then
        shasum -a 256 "$1" | awk '{print $1}'
    else
        die "sha256sum or shasum is required to verify the download"
    fi
}

need curl
need tar
need uname
need mktemp

os="$(uname -s)"
machine="$(uname -m)"

case "$os" in
    Linux) os=linux ;;
    Darwin) os=darwin ;;
    *) die "unsupported operating system: $os (use the release .zip on Windows)" ;;
esac

case "$machine" in
    x86_64|amd64) arch=x86_64 ;;
    arm64|aarch64) arch=aarch64 ;;
    *) die "unsupported architecture: $machine" ;;
esac

case "$os-$arch" in
    linux-x86_64)
        libc="${CARVEX_LIBC:-musl}"
        case "$libc" in
            musl) target=x86_64-unknown-linux-musl ;;
            gnu) target=x86_64-unknown-linux-gnu ;;
            *) die "CARVEX_LIBC must be musl or gnu, got: $libc" ;;
        esac
        ;;
    linux-aarch64)
        target=aarch64-unknown-linux-musl
        ;;
    darwin-x86_64)
        target=x86_64-apple-darwin
        ;;
    darwin-aarch64)
        target=aarch64-apple-darwin
        ;;
    *)
        die "no CarveX release archive for $os-$arch"
        ;;
esac

if [ -z "$VERSION" ]; then
    latest_url="$(curl -fsSL -o /dev/null -w '%{url_effective}' \
        "https://github.com/$REPO/releases/latest")" \
        || die "cannot resolve the latest release for $REPO"
    VERSION="${latest_url##*/}"
fi
VERSION="${VERSION#v}"
[ -n "$VERSION" ] || die "could not determine a release version"

if [ -n "${CARVEX_BASE_URL:-}" ]; then
    base_url="$CARVEX_BASE_URL"
else
    base_url="https://github.com/$REPO/releases/download/v$VERSION"
fi

archive="carvex-$VERSION-$target.tar.gz"
tmp="$(mktemp -d "${TMPDIR:-/tmp}/carvex-install.XXXXXX")"
trap 'rm -rf "$tmp"' EXIT

printf 'Downloading %s\n' "$archive"
curl -fsSL "$base_url/$archive" -o "$tmp/$archive" \
    || die "cannot download $base_url/$archive"
curl -fsSL "$base_url/SHA256SUMS" -o "$tmp/SHA256SUMS" \
    || die "cannot download $base_url/SHA256SUMS"

expected="$(awk -v file="$archive" '$2 == file { print $1; exit }' "$tmp/SHA256SUMS")"
[ -n "$expected" ] || die "SHA256SUMS has no entry for $archive"
actual="$(sha256_file "$tmp/$archive")"
[ "$expected" = "$actual" ] || die "checksum mismatch for $archive"

if [ "$VERIFY_ATTESTATION" = "1" ]; then
    need gh
    gh attestation verify "$tmp/$archive" --repo "$REPO"
fi

mkdir "$tmp/extract"
tar -xzf "$tmp/$archive" -C "$tmp/extract"
binary="$tmp/extract/carvex"
[ -f "$binary" ] || die "archive does not contain carvex"
chmod +x "$binary"

reported="$("$binary" --version | head -n 1 | tr -d '\r')"
case "$reported" in
    *"$VERSION"*) ;;
    *) die "version check failed: expected $VERSION, got: $reported" ;;
esac

mkdir -p "$INSTALL_DIR"
install -m 0755 "$binary" "$INSTALL_DIR/carvex"
printf 'Installed carvex %s (%s) to %s/carvex\n' "$VERSION" "$target" "$INSTALL_DIR"

case ":$PATH:" in
    *":$INSTALL_DIR:"*) ;;
    *) printf 'Add %s to PATH to run carvex from any directory.\n' "$INSTALL_DIR" ;;
esac
