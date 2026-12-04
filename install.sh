#!/bin/sh
# install.sh: installs collab's latest release into ~/.local/bin.
#   curl -fsSL https://raw.githubusercontent.com/stoolap/collab/main/install.sh | sh
set -eu
case $(uname -s) in
  Linux) os=unknown-linux-gnu ;;
  Darwin) os=apple-darwin ;;
  *) echo "collab runs on Linux and macOS only" >&2; exit 1 ;;
esac
case $(uname -m) in
  x86_64 | amd64) arch=x86_64 ;;
  arm64 | aarch64) arch=aarch64 ;;
  *) echo "collab has no build for $(uname -m); build it with cargo install --git https://github.com/stoolap/collab" >&2; exit 1 ;;
esac
dir=$HOME/.local/bin
mkdir -p "$dir"
# to a file first: a failed download stops here with curl's own error
tmp=$(mktemp)
trap 'rm -f "$tmp"' EXIT
curl -fsSL -o "$tmp" "https://github.com/stoolap/collab/releases/latest/download/collab-$arch-$os.tar.gz"
tar -xzf "$tmp" -C "$dir" collab
echo "collab installed: $dir/collab"
case :$PATH: in
  *:"$dir":*) ;;
  *) echo "$dir is not on PATH: add it in your shell's profile" ;;
esac
