#!/bin/sh
# Fetches the official 7-Zip command line (`7zz`) from 7-zip.org and verifies it. 039 uses it to join
# and extract multi-part or password-protected downloads, which libarchive cannot read. Linux takes
# the statically linked `7zzs`, installed under the name `7zz`. Used by the container images and the
# native packages.
#
# Usage: fetch-7zip.sh <linux-x86_64|linux-aarch64|macos-arm64> <dest-dir>
#   → <dest-dir>/7zz, <dest-dir>/License.txt
set -eu

VERSION=2600
usage="usage: fetch-7zip.sh <linux-x86_64|linux-aarch64|macos-arm64> <dest-dir>"
platform="${1:?$usage}"
dest="${2:?$usage}"

case "$platform" in
    linux-x86_64 | amd64)
        name=linux-x64 binary=7zzs sha256=c74dc4a48492cde43f5fec10d53fb2a66f520e4a62a69d630c44cb22c477edc6 ;;
    linux-aarch64 | arm64)
        name=linux-arm64 binary=7zzs sha256=aa8f3d0a19af9674d3af0ec788b4e261501071e626cd75ad149f1c2c176cc87d ;;
    macos-arm64 | mac-arm64)
        name=mac binary=7zz sha256=8a2ea734b52b2cb7d568f5f13e0a137bea3004b221bdbee53197728a9051c849 ;;
    *) echo "fetch-7zip: no official build for '$platform'" >&2; exit 1 ;;
esac

sha256_of() {
    if command -v sha256sum >/dev/null 2>&1; then sha256sum "$1"; else shasum -a 256 "$1"; fi | cut -d' ' -f1
}

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
archive="$work/7z.tar.xz"
curl -fsSL --retry 3 -o "$archive" "https://www.7-zip.org/a/7z${VERSION}-${name}.tar.xz"
actual="$(sha256_of "$archive")"
if [ "$actual" != "$sha256" ]; then
    echo "fetch-7zip: checksum mismatch for $name: $actual" >&2
    exit 1
fi
tar -xJf "$archive" -C "$work" "$binary" License.txt
mkdir -p "$dest"
install -m 0755 "$work/$binary" "$dest/7zz"
install -m 0644 "$work/License.txt" "$dest/License.txt"
