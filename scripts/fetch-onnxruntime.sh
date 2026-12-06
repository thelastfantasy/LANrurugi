#!/bin/sh
# Fetches a pinned ONNX Runtime shared library (an official microsoft/onnxruntime release asset) and
# verifies it. In 2026-11 the upstream `microsoft/onnxruntime` GitHub repository stopped answering
# (404, including every release asset) and no official replacement host serves these tarballs, so
# they come from an npmmirror copy. The checksum below is what makes the mirror safe to use -- do
# not drop it. Used by the native packages and by both container images. The embedding, OCR and inpaint models load it at run time through `ort`'s
# `load-dynamic` feature, so its version only has to satisfy `ort`'s minimum.
#
# Usage: fetch-onnxruntime.sh <linux-x86_64|linux-aarch64|macos-arm64|linux-x86_64-cuda13> <dest-dir>
#   → <dest-dir>/lib/libonnxruntime.* (the real file and its symlinks), and for the CUDA flavor the
#     two provider libraries it loads by name from the same directory; LICENSE, ThirdPartyNotices.txt
#
# The mirror is tried first: the upstream URLs only answer 404 now, and asking them first just added
# a failed request to every build. Both serve the same file, and the checksum decides either way.
set -eu

VERSION=1.27.0
usage="usage: fetch-onnxruntime.sh <linux-x86_64|linux-aarch64|macos-arm64> <dest-dir>"
platform="${1:?$usage}"
dest="${2:?$usage}"

case "$platform" in
    linux-x86_64 | amd64)
        name=linux-x64 sha256=547e40a48f1fe73e3f812d7c88a948612c23f896b91e4e2ee1e232d7b468246f ;;
    linux-aarch64 | arm64)
        name=linux-aarch64 sha256=3e4d83ac06924a32a07b6d7f91ce6f852876153fc0bbdf931bf517a140bfbe48 ;;
    macos-arm64 | mac-arm64)
        name=osx-arm64 sha256=545e81c58152353acb0d1e8bd6ce4b62f830c0961f5b3acfedc790ffd76e477a ;;
    # CUDA 13 (Blackwell `sm_120` needs it; the CUDA 12 build has no kernels for it), for the dev
    # image's GPU worker. Its checksum was taken from the mirror after upstream went away, so unlike
    # the CPU ones it could not be compared with the original.
    linux-x86_64-cuda13 | amd64-cuda13)
        name=linux-x64-gpu_cuda13 sha256=1a3227e1dc2f53d9f877c93278af500b15e26d99aa5ade877692138b3ab7d351 ;;
    *) echo "fetch-onnxruntime: no official build for '$platform'" >&2; exit 1 ;;
esac

sha256_of() {
    if command -v sha256sum >/dev/null 2>&1; then sha256sum "$1"; else shasum -a 256 "$1"; fi | cut -d' ' -f1
}

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
curl -fsSL -o "$work/ort.tgz" \
    "https://registry.npmmirror.com/-/binary/onnxruntime/v${VERSION}/onnxruntime-${name}-${VERSION}.tgz" \
    || curl -fsSL -o "$work/ort.tgz" \
        "https://github.com/microsoft/onnxruntime/releases/download/v${VERSION}/onnxruntime-${name}-${VERSION}.tgz"
actual="$(sha256_of "$work/ort.tgz")"
if [ "$actual" != "$sha256" ]; then
    echo "fetch-onnxruntime: checksum mismatch for onnxruntime-${name}-${VERSION}.tgz (got $actual)" >&2
    exit 1
fi
tar -xzf "$work/ort.tgz" -C "$work"
src="$work/onnxruntime-${name}-${VERSION}"
mkdir -p "$dest/lib"
# Only the runtime itself (cp -P keeps the soname symlinks); no headers, cmake files or dSYMs.
for f in "$src"/lib/libonnxruntime.so* "$src"/lib/libonnxruntime*.dylib \
    "$src"/lib/libonnxruntime_providers_cuda.so "$src"/lib/libonnxruntime_providers_shared.so; do
    [ -e "$f" ] || [ -L "$f" ] || continue
    cp -P "$f" "$dest/lib/"
done
# The macOS tarball ships the unversioned name as a second full copy; link it instead.
if [ -f "$dest/lib/libonnxruntime.dylib" ] && [ ! -L "$dest/lib/libonnxruntime.dylib" ]; then
    ln -sf "libonnxruntime.${VERSION}.dylib" "$dest/lib/libonnxruntime.dylib"
fi
cp "$src/LICENSE" "$src/ThirdPartyNotices.txt" "$dest/"
echo "fetch-onnxruntime: ONNX Runtime ${VERSION} (${name}) -> ${dest}/lib"
