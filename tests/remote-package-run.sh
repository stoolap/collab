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
export PATH="$cache/bundler/node_modules/.bin:/opt/homebrew/bin:$HOME/.cargo/bin:$PATH"

cache_mb() { du -sm "$cache" | cut -f1; }

build() {
    cd "$trial/src"
    toolchain=$(rustc -V)
    if [ -d "$cache" ]; then
        size=$(cache_mb)
        if [ "$(cat "$cache/rustc" 2>/dev/null)" != "$toolchain" ]; then
            echo 'cache: emptied, rustc changed'
            rm -rf -- "${cache:?}"
        elif [ "$size" -gt "$limit_mb" ]; then
            echo "cache: emptied, $size MB is over the limit of $limit_mb MB"
            rm -rf -- "${cache:?}"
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
