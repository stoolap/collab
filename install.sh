#!/bin/sh
# install.sh: installs collab's latest release into ~/.local/bin.
#   curl -fsSL https://cllb.sh/install.sh | sh
# The script on main must work with the latest published release.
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
asset=collab-$arch-$os.tar.gz
# the latest release's asset, its address and the sha256 GitHub computed
# for it, as collab update checks it: one field a line, the asset's from
# its name to its address
fields=$(curl -fsSL https://api.github.com/repos/stoolap/collab/releases/latest | tr ',{}' '\n\n\n' |
  sed -n "/\"name\": *\"$asset\"/,/\"browser_download_url\"/p")
want=$(printf '%s\n' "$fields" | sed -n 's/.*"digest": *"sha256:\([0-9a-f]*\)".*/\1/p')
url=$(printf '%s\n' "$fields" | sed -n 's/.*"browser_download_url": *"\([^"]*\)".*/\1/p')
if [ -z "$want" ] || [ -z "$url" ]; then
  echo "GitHub gives no sha256 for $asset in the latest release" >&2
  exit 1
fi
dir=$HOME/.local/bin
mkdir -p "$dir"
# to a file first: a failed download stops here with curl's own error
tmp=$(mktemp)
trap 'rm -f "$tmp"' EXIT
curl -fsSL -o "$tmp" "$url"
got=$( (sha256sum "$tmp" 2>/dev/null || shasum -a 256 "$tmp") | cut -d' ' -f1)
if [ "$got" != "$want" ]; then
  echo "the download's sha256 is $got, GitHub gives $want: nothing installed" >&2
  exit 1
fi
tar -xzf "$tmp" -C "$dir" collab
echo "collab installed: $dir/collab"
case :$PATH: in
  *:"$dir":*) ;;
  *)
    # Escape single quotes before printing the path as a shell word.
    quoted=$(printf '%s' "$dir" | sed "s/'/'\\\\''/g")
    printf "Add Collab to PATH for this shell:\n  export PATH='%s':\"\$PATH\"\n" "$quoted"
    case ${SHELL-} in
      */bash | bash)
        rc=.bashrc
        # A macOS terminal opens a login bash: it reads the first of these.
        if [ "$(uname -s)" = Darwin ]; then
          rc=.bash_profile
          for file in .bash_profile .bash_login .profile; do
            [ ! -e "$HOME/$file" ] || { rc=$file; break; }
          done
        fi
        echo "To keep this change, add that line to ~/$rc."
        ;;
      */zsh | zsh) echo 'To keep this change, add that line to ~/.zshrc.' ;;
      *) echo "To keep this change, add that line to your shell's profile." ;;
    esac
    printf "Or run Collab by its full path:\n  '%s/collab'\n" "$quoted"
    ;;
esac
