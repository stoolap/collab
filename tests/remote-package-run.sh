# Run by tests/remote-package.sh on macOS. Builds the source in the trial
# folder with the kept cache and puts the package in the trial's `package`.
# The last line is "package ready" when it passed.
# Keep it to bash 3.2: macOS runs this with /bin/bash.
set -eu
# Fixed names, the same as in remote-package.sh: this script empties the cache
# folder, so no argument may name it.
trial=$HOME/collab-package-trial
cache=$HOME/collab-package-cache
limit_mb=8000
arch=${1:-}
feature=${2:-}
export PATH="$cache/bundler/node_modules/.bin:/opt/homebrew/bin:$HOME/.cargo/bin:$PATH"

cache_mb() { du -sm "$cache" | cut -f1; }

clear_cache() (
    echo "cache: emptied, $1"
    shopt -s dotglob nullglob
    for entry in "$cache"/*; do
        [ "${entry##*/}" = for-semih ] || rm -rf -- "$entry"
    done
    if [ "$(cache_mb)" -gt "$limit_mb" ]; then
        echo "cache: kept for-semih above the $limit_mb MB limit"
    fi
)

build() {
    cd "$trial/src"
    toolchain=$(rustc -V)
    if [ -d "$cache" ]; then
        size=$(cache_mb)
        if [ "$(cat "$cache/rustc" 2>/dev/null)" != "$toolchain" ]; then
            clear_cache 'rustc changed'
        elif [ "$size" -gt "$limit_mb" ]; then
            clear_cache "$size MB is over the limit of $limit_mb MB"
        fi
    fi
    mkdir -p "$cache/target"
    echo "$toolchain" >"$cache/rustc"
    export CARGO_HOME="$cache/cargo" npm_config_cache="$cache/npm"
    # package-macos.sh builds in desktop/target.
    ln -s "$cache/target" desktop/target
    tauri=$(sed -n "s/.*= 'tauri-cli \([0-9.]*\)' .*/\1/p" desktop/package/package-macos.sh)
    [ "$(tauri --version 2>/dev/null)" = "tauri-cli $tauri" ] ||
        npm install --prefix "$cache/bundler" --no-audit --no-fund --save-exact "@tauri-apps/cli@$tauri"
    sh desktop/package/package-macos.sh
    app=desktop/target/macos/release/bundle/macos
    if [ -n "$feature" ]; then
        case $arch in x86_64|aarch64) ;; *) exit 2 ;; esac
        # Only the trial builder takes this path. Keep the release packaging script unchanged.
        target="$PWD/desktop/target/macos"
        (cd desktop && cargo build --locked --release --bin collab-desktop --features "packaged,$feature" --target-dir "$target")
        contents="$app/Collab.app/Contents"
        install -m 755 "$target/release/collab-desktop" "$contents/MacOS/collab-desktop"
        mkdir -p "$contents/Resources/docker-cli"
        install -m 644 "$trial/linux-cli-$arch" "$contents/Resources/docker-cli/collab-$arch"
        codesign --force --sign - "$app/Collab.app"
    fi
    codesign --verify --deep --strict "$app/Collab.app"
    mkdir "$trial/package"
    tar -czf "$trial/package/Collab.app.tgz" -C "$app" Collab.app
}

# The build has its own process group, so that remote-package.sh can stop all of it.
set -m
(set -e; build) </dev/null &
pid=$!
set +m
echo "$pid" >"$trial/build.pgid"
status=0
wait "$pid" || status=$?
rm -f "$trial/build.pgid"
[ ! -d "$cache" ] || echo "cache: $(cache_mb) MB in $cache, limit $limit_mb MB"
[ "$status" = 0 ] || exit "$status"
echo 'package ready'
