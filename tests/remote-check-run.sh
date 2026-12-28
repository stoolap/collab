# Run by tests/remote-check.sh on a Unix host, as `bash -s` with dir, desktop,
# fmt_limit and build_limit set before this text. Runs cargo fmt, clippy and
# nextest in $dir/src, or desktop/check.sh if $desktop is true, each with its
# own wall-clock limit, under a home, temp and cargo home inside $dir. Writes $dir/logs/STAGE.log and one line
# per stage to $dir/logs/stages: "STAGE EXIT SECONDS DEADLINE".
# Keep it to bash 3.2: macOS runs this with /bin/bash.
set -u
echo $$ >"$dir/runner.pid"
# ssh gives a Mac no Homebrew path, and the tests of the archives need its zstd.
PATH="$HOME/.cargo/bin:$PATH:/opt/homebrew/bin"
sysroot=$(rustc --print sysroot) || exit 2
mkdir "$dir/home" "$dir/tmp" "$dir/cargo" "$dir/logs"
printf '[source.crates-io]\nreplace-with = "vendored-sources"\n[source.vendored-sources]\ndirectory = "%s"\n' \
    "$dir/vendor" >"$dir/cargo/config.toml"
# A hung test ends as TIMEOUT after 2 minutes, before the stage limit.
printf "[profile.default]\nslow-timeout = { period = '30s', terminate-after = 4 }\n" >"$dir/nextest.toml"
for v in $(compgen -e); do
    case $v in COLLAB_* | OPENAI_* | ANTHROPIC_* | CLAUDE_* | CODEX_* | CARGO_* | RUSTUP_*) unset "$v" ;; esac
done
if [ "$(uname -s)" = Darwin ]; then
    # The browser tests take only Playwright's browser, never an installed one
    # of the person. Without it the path names no file, and they do nothing.
    COLLAB_BROWSER=$dir/no-browser
    for app in "$HOME/Library/Caches/ms-playwright"/chromium-*/chrome-mac-*/*.app/Contents/MacOS/*; do
        if [ -x "$app" ]; then COLLAB_BROWSER=$app; fi
    done
    # Chromium's open UDP sockets can bring up a firewall dialog there.
    COLLAB_TEST_NO_UDP_CONTROL=1
    export COLLAB_BROWSER COLLAB_TEST_NO_UDP_CONTROL
fi
export PATH="$sysroot/bin:$PATH" HOME="$dir/home" TMPDIR="$dir/tmp" CARGO_HOME="$dir/cargo" \
    CARGO_TARGET_DIR="$dir/target" CARGO_NET_OFFLINE=true COLLAB_NO_UPDATE=1 GIT_CONFIG_NOSYSTEM=1
cd "$dir/src" || exit 2
uname -sm
rustc -V

alive() {
    case $(ps -o stat= -p "$1" 2>/dev/null) in '' | Z*) return 1 ;; esac
}

# "collab-check: running BINARY TEST" for each test binary of this run that
# runs now: nextest starts one process per test, with --exact and its name.
running_tests() {
    ps -axo command= | while read -r exe rest; do
        case $exe in "$dir/target/"*) ;; *) continue ;; esac
        case " $rest " in *" --exact "*) ;; *) continue ;; esac
        test=${rest#*--exact }
        bin=${exe##*/}
        [[ $bin =~ ^(.*)-[0-9a-f]{16}$ ]] && bin=${BASH_REMATCH[1]}
        echo "collab-check: running $bin ${test%% *}"
    done
}

# stage NAME LIMIT COMMAND...: on the limit, note the running tests and mark
# the log, then stop the command's process group (TERM, then KILL after
# 10 s). What the stop makes nextest write goes after the mark.
stage() {
    name=$1 limit=$2
    shift 2
    log="$dir/logs/$name.log" start=$SECONDS hit=0
    echo ">>> $name"
    set -m
    "$@" >>"$log" 2>&1 </dev/null &
    pid=$!
    set +m
    echo "$pid" >"$dir/stage.pgid"
    while alive "$pid" && [ $((SECONDS - start)) -lt "$limit" ]; do sleep 1; done
    if alive "$pid"; then
        hit=1
        running_tests >>"$log"
        echo 'collab-check: deadline' >>"$log"
        kill -TERM -- "-$pid" 2>/dev/null
        n=0
        while alive "$pid" && [ $n -lt 10 ]; do sleep 1 && n=$((n + 1)); done
        kill -KILL -- "-$pid" 2>/dev/null
    fi
    wait "$pid"
    rc=$?
    rm -f "$dir/stage.pgid"
    echo "<<< $name exit $rc $((SECONDS - start))s"
    echo "$name $rc $((SECONDS - start)) $hit" >>"$dir/logs/stages"
}

desktop_nextest() {
    cargo build --locked --manifest-path ../Cargo.toml --bin collab || return
    export COLLAB_DESKTOP_TEST_CLI="$CARGO_TARGET_DIR/debug/collab"
    exec cargo nextest "$@"
}

if [ -f "$dir/filter" ]; then
    name=test
    nextest=(cargo nextest)
    if "$desktop"; then
        name=desktop
        cd desktop || exit 2
        export COLLAB_WEB_DEPS_CACHED_ONLY=0 COLLAB_WEB_DEPS_DIR="$dir/web-deps"
        nextest=(desktop_nextest)
    fi
    stage "$name" "$build_limit" "${nextest[@]}" run --config-file "$dir/nextest.toml" --locked \
        --no-fail-fast --color never --status-level pass --final-status-level none -E "$(cat "$dir/filter")"
elif "$desktop"; then
    # The Web dependencies come from npm. The user's own cache of them stays as it is.
    export COLLAB_WEB_DEPS_CACHED_ONLY=0 COLLAB_WEB_DEPS_DIR="$dir/web-deps"
    stage desktop "$build_limit" sh desktop/check.sh --locked --no-fail-fast \
        --color never --status-level pass --final-status-level none
else
    stage fmt "$fmt_limit" cargo fmt --check
    stage clippy "$build_limit" cargo clippy --locked -q --all-targets -- -D warnings
    stage test "$build_limit" cargo nextest run --config-file "$dir/nextest.toml" --locked --no-fail-fast \
        --color never --status-level pass --final-status-level none
fi
rm -f "$dir/runner.pid"
