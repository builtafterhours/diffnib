#!/bin/sh
# Install the latest (or a chosen) DiffNib release binary. No Rust toolchain needed.
#
#   sh install.sh                     # latest release into ~/.local/bin
#   sh install.sh --version 0.2.0     # a specific release
#   sh install.sh --dir /usr/local/bin
#
# Works on macOS (Apple silicon and Intel), Linux (x86_64 and arm64, any
# distribution), and Windows under Git Bash. Downloads with the GitHub CLI when
# it is signed in (needed while the repository is private), otherwise with curl
# or wget, and verifies the archive against the release's SHA256SUMS.
set -eu

REPO="builtafterhours/diffnib"
version=""
dir="${DIFFNIB_INSTALL_DIR:-$HOME/.local/bin}"

while [ $# -gt 0 ]; do
  case "$1" in
    --version) version="${2#v}"; shift 2 ;;
    --dir) dir="$2"; shift 2 ;;
    -h|--help) echo "usage: install.sh [--version X.Y.Z] [--dir DIR]  (default dir: ~/.local/bin or \$DIFFNIB_INSTALL_DIR)"; exit 0 ;;
    *) echo "unknown option: $1" >&2; exit 2 ;;
  esac
done

fail() { echo "diffnib install: $*" >&2; exit 1; }

case "$(uname -s)" in
  Darwin) target=universal2-apple-darwin; exe=diffnib ;;
  Linux)
    case "$(uname -m)" in
      x86_64|amd64) target=x86_64-unknown-linux-musl ;;
      aarch64|arm64) target=aarch64-unknown-linux-musl ;;
      *) fail "no prebuilt binary for Linux $(uname -m); build from source with cargo" ;;
    esac
    exe=diffnib ;;
  MINGW*|MSYS*|CYGWIN*) target=x86_64-pc-windows-gnu; exe=diffnib.exe ;;
  *) fail "no prebuilt binary for $(uname -s); build from source with cargo" ;;
esac

have() { command -v "$1" >/dev/null 2>&1; }
use_gh=false
if have gh && gh auth status >/dev/null 2>&1; then use_gh=true; fi

if [ -z "$version" ]; then
  if $use_gh; then
    tag="$(gh release view --repo "$REPO" --json tagName --jq .tagName)"
  else
    # The latest-release URL redirects to .../releases/tag/vX.Y.Z.
    url="https://github.com/$REPO/releases/latest"
    if have curl; then
      tag="$(curl -fsSLI -o /dev/null -w '%{url_effective}' "$url")" || tag=""
    else
      tag="$(wget -q -S --spider "$url" 2>&1 | sed -n 's/^ *Location: //p' | tail -n 1)" || tag=""
    fi
    tag="${tag##*/}"
  fi
  version="${tag#v}"
fi
case "$version" in
  [0-9]*) ;;
  *) fail "cannot find the latest release (is $REPO private? sign in with 'gh auth login')" ;;
esac

name="diffnib-$version-$target"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT

echo "Downloading DiffNib $version for $target"
if $use_gh; then
  gh release download "v$version" --repo "$REPO" --dir "$tmp" \
    --pattern "$name.tar.gz" --pattern SHA256SUMS
else
  base="https://github.com/$REPO/releases/download/v$version"
  for file in "$name.tar.gz" SHA256SUMS; do
    if have curl; then
      curl -fsSL -o "$tmp/$file" "$base/$file" || fail "cannot download $file (is $REPO private? sign in with 'gh auth login')"
    elif have wget; then
      wget -q -O "$tmp/$file" "$base/$file" || fail "cannot download $file (is $REPO private? sign in with 'gh auth login')"
    else
      fail "needs curl, wget, or the GitHub CLI"
    fi
  done
fi

expected="$(awk -v f="$name.tar.gz" '$2 == f { print $1 }' "$tmp/SHA256SUMS")"
[ -n "$expected" ] || fail "$name.tar.gz is not listed in SHA256SUMS"
if have sha256sum; then
  actual="$(sha256sum "$tmp/$name.tar.gz" | awk '{ print $1 }')"
else
  actual="$(shasum -a 256 "$tmp/$name.tar.gz" | awk '{ print $1 }')"
fi
[ "$actual" = "$expected" ] || fail "checksum mismatch for $name.tar.gz"

tar -C "$tmp" -xzf "$tmp/$name.tar.gz"
mkdir -p "$dir"
# Replace through a temporary name so a running copy is never left half-written.
cp "$tmp/$name/$exe" "$dir/.$exe.new"
chmod 755 "$dir/.$exe.new"
mv -f "$dir/.$exe.new" "$dir/$exe"

echo "Installed $("$dir/$exe" --version) to $dir/$exe"
case ":$PATH:" in
  *":$dir:"*) ;;
  *) echo "Add $dir to your PATH, for example: export PATH=\"$dir:\$PATH\"" ;;
esac
