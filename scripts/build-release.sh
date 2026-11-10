#!/bin/sh
# Build DiffNib's release archives for every supported platform from one Linux or
# macOS host with Docker. Everything is cross-compiled inside the cargo-zigbuild
# image, so the host needs only Docker: no Rust toolchain, SDKs or C libraries.
#
#   scripts/build-release.sh [version]
#
# Writes dist/diffnib-<version>-<target>.tar.gz (plus a .zip for Windows) and
# dist/SHA256SUMS. The version defaults to the one in Cargo.toml.
#
# Linux binaries are static musl builds with libdbus compiled in (the `vendored`
# feature), so they run on any distribution without extra packages. macOS is one
# universal binary for Apple silicon and Intel.
set -eu

IMAGE="${DIFFNIB_BUILD_IMAGE:-ghcr.io/rust-cross/cargo-zigbuild:0.24.0}"
TARGETS="x86_64-unknown-linux-musl aarch64-unknown-linux-musl universal2-apple-darwin x86_64-pc-windows-gnu"

root="$(cd "$(dirname "$0")/.." && pwd)"
cd "$root"
version="${1:-$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -n 1)}"
[ -n "$version" ] || { echo "cannot read the version from Cargo.toml" >&2; exit 1; }

rm -rf dist
mkdir -p dist

# The registry volume keeps downloaded crates between runs; target/ stays in the
# container so host builds are never mixed with cross builds.
docker run --rm --platform linux/amd64 \
  -v "$root":/src:ro \
  -v "$root/dist":/dist \
  -v diffnib-cargo-registry:/root/.cargo/registry \
  -e TARGETS="$TARGETS" -e VERSION="$version" \
  "$IMAGE" sh -euc '
    command -v zip >/dev/null || { apt-get update -qq && apt-get install -y -qq zip >/dev/null; }
    cp -r /src /build
    cd /build
    rm -rf target dist
    # Stamp the package and its lockfile entry together so --locked builds report the release version.
    sed -i "s/^version = \"[^\"]*\"$/version = \"$VERSION\"/" Cargo.toml
    sed -i "/^name = \"diffnib\"$/ { n; s/^version = .*/version = \"$VERSION\"/; }" Cargo.lock
    for target in $TARGETS; do
      echo "::group::build $target"
      case "$target" in
        *-linux-*) features="--features vendored" ;;
        *) features="" ;;
      esac
      case "$target" in
        universal2-apple-darwin) rustup target add aarch64-apple-darwin x86_64-apple-darwin ;;
        *) rustup target add "$target" ;;
      esac
      cargo zigbuild --locked --release --target "$target" $features
      case "$target" in
        *-windows-*) exe=diffnib.exe ;;
        *) exe=diffnib ;;
      esac
      name="diffnib-$VERSION-$target"
      mkdir -p "stage/$name"
      cp "target/$target/release/$exe" README.md "stage/$name/"
      tar -C stage -czf "/dist/$name.tar.gz" "$name"
      case "$target" in
        *-windows-*) (cd stage && zip -qr "/dist/$name.zip" "$name") ;;
      esac
      echo "::endgroup::"
    done
    cd /dist
    sha256sum ./*.tar.gz ./*.zip | sed "s| \./| |" > SHA256SUMS
    cat SHA256SUMS
  '
