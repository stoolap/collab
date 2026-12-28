#!/usr/bin/env bash
# Exercise tests/remote-check.sh with a fake `ssh mac` that runs on this
# machine, a tiny crate whose tests pass, fail or hang, and real cargo.
set -euo pipefail
checker=$(realpath "$(dirname "$0")/remote-check.sh")
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
export TMPDIR="$tmp/remote" REMOTE_CHECK_TMP="$tmp/remote" COLLAB_SCRATCH="$tmp/out" PATH="$tmp/bin:$PATH"
mkdir "$tmp/bin" "$tmp/remote" "$tmp/out" "$tmp/repo"
cat >"$tmp/bin/ssh" <<'EOF'
#!/usr/bin/env bash
while [ "${1:0:1}" = - ]; do
    case $1 in -o) shift 2 ;; *) shift ;; esac
done
test "$1" = mac || exit 255
shift
# FAKE_WAIT keeps a run at its first call to the machine, with its bundle made.
test -z "${FAKE_WAIT:-}" || exec sleep 5
# FAKE_STALL is a file with one line for each copy that loses its connection.
# The machine does not notice: its tar gets no more bytes and no end.
if [[ $* = *'tar -xzf'* && -s ${FAKE_STALL:-} ]]; then
    sed 1d "$FAKE_STALL" >"$FAKE_STALL.next"
    mv "$FAKE_STALL.next" "$FAKE_STALL"
    exec 3<&0
    { head -c 1000 <&3; exec sh -c 'echo $$ >>"$0"; exec sleep 600' "$FAKE_STALL.open"; } | bash -c "$*" &
    sleep 1
    exit 255
fi
exec bash -c "$*"
EOF
# The machine running this test builds other things: only FAKE_BUSY makes it busy.
cat >"$tmp/bin/pgrep" <<'EOF'
#!/bin/sh
test -n "${FAKE_BUSY:-}" && echo 4242
test -n "${FAKE_BUSY:-}"
EOF
# FAKE_KEEP makes the remote directory impossible to remove.
cat >"$tmp/bin/rm" <<'EOF'
#!/bin/sh
case "$*" in *collab-check*) test -n "${FAKE_KEEP:-}" && exit 1 ;; esac
exec /bin/rm "$@"
EOF
chmod +x "$tmp/bin/"*

cd "$tmp/repo"
git init -q -b main
git config user.name Test
git config user.email test@example.invalid
cat >Cargo.toml <<'EOF'
[package]
name = "fx"
version = "0.1.0"
edition = "2024"
EOF
mkdir src
cat >src/lib.rs <<'EOF'
#[cfg(test)]
fn mode() -> String {
    std::env::var("FX_MODE").unwrap_or_default()
}

#[test]
fn passes() {}

#[test]
fn fails() {
    assert!(!mode().contains("fail"));
}

#[test]
fn hangs() {
    if mode().contains("hang") {
        std::thread::sleep(std::time::Duration::from_secs(600));
    }
}
EOF
cargo generate-lockfile -q --offline
mkdir -p desktop/src
cp Cargo.toml Cargo.lock desktop/
cp src/lib.rs desktop/src/lib.rs
mkdir src/bin
cat >src/bin/collab.rs <<'EOF'
fn main() {
    println!("fixture CLI");
}
EOF
cat >>desktop/src/lib.rs <<'EOF'

#[test]
fn has_built_cli() {
    let cli = std::env::var_os("COLLAB_DESKTOP_TEST_CLI").expect("CLI path");
    let output = std::process::Command::new(cli).output().unwrap();
    assert!(output.status.success());
    assert_eq!(output.stdout, b"fixture CLI\n");
}
EOF
git add -A
git commit -qm fixture

status=0
run() {
    status=0
    FX_MODE=$1 "$checker" mac HEAD "${@:2}" >"$tmp/stdout" 2>&1 || status=$?
}
fail() {
    echo "FAIL: $1 (exit $status)" >&2
    cat "$tmp/stdout" >&2
    exit 1
}
summary() { grep -A20 "^$(git rev-parse --short=8 HEAD) · " "$tmp/stdout"; }
log_dir() { summary | sed -n 's/^log: //p'; }
remote_gone() {
    test ! -e "$TMPDIR/collab-check" || fail 'the remote directory is left'
    ps -axo command= | awk -v d="$TMPDIR/collab-check" 'index($1, d "/") == 1 || $0 == "tar -xzf - -C " d { found = 1 } END { exit found }' ||
        fail 'a process is left'
}
# bundles: the local bundle directories, of this and of earlier runs.
bundles() { find "$tmp/out" "$tmp/remote" -maxdepth 2 \( -name 'stage.*' -o -name 'tmp.*' \); }

# A killed run leaves its bundle in its own log directory. The next run on
# that machine removes it, and keeps the bundle of a run that still lives.
FAKE_WAIT=1 "$checker" mac HEAD >"$tmp/stdout" 2>&1 &
killed=$!
for _ in $(seq 100); do
    left=$(bundles)
    [ -z "$left" ] || [ ! -e "$left/run.ps1" ] || break
    sleep 0.1
done
kill -KILL "$killed"
wait "$killed" 2>/dev/null || true
case $left in
"$tmp/out/remote-check-mac-$(git rev-parse --short=8 HEAD)."*"/stage.$killed") test -e "$left/run.ps1" || fail 'the bundle was not made' ;;
*) fail "the bundle of the killed run is in '$left'" ;;
esac
# Kept too: names no run makes, and a bundle behind a link. $killed names no process now.
live=$tmp/out/remote-check-mac-00000000.live00/stage.$$
other=$tmp/out/remote-check-mac-00000000.live00/stage.backup
notes=$tmp/out/remote-check-mac-notes/stage.$killed
linked=$tmp/linked/stage.$killed
mkdir -p "$live" "$other" "$notes" "$linked"
ln -s "$tmp/linked" "$tmp/out/remote-check-mac-00000000.link00"

run pass
test $status = 0 || fail 'a passing commit'
summary | head -1 | grep -qx '[0-9a-f]\{8\} · mac · test · passed · [0-9]*s · removed' || fail 'the summary line'
remote_gone
test ! -e "$left" || fail 'the bundle of the killed run is left'
for kept in "$live" "$other" "$notes" "$linked"; do
    test -d "$kept" || fail "the next run removed $kept"
done
rm -r "${live%/*}" "${notes%/*}" "$tmp/linked" "$tmp/out/remote-check-mac-00000000.link00"
test -z "$(bundles)" || fail 'the bundle of a passing run'

# A copy whose connection dies starts again, and gives up after the last try.
# A copy into a neighbour directory is not the run's: it goes on.
mkdir "$TMPDIR/collab-check-old"
mkfifo "$tmp/open"
tar -xzf - -C "$TMPDIR/collab-check-old" <"$tmp/open" 2>/dev/null &
neighbour=$!
exec 4>"$tmp/open"
export FAKE_STALL=$tmp/stalls
for stalls in 1 3; do
    seq "$stalls" >"$FAKE_STALL"
    run pass --only 'test(=passes)'
    xargs kill <"$FAKE_STALL.open"
    test "$(wc -l <"$FAKE_STALL.open" | tr -d ' ')" = "$stalls" || fail 'the number of copies'
    rm "$FAKE_STALL.open"
    test "$(summary | grep -c '^copy: the connection stalled or was lost, try [123] of 3$')" = "$stalls" || fail 'the stalled copies'
    if [ "$stalls" = 1 ]; then
        test $status = 0 || fail 'a copy that came at the second try'
    else
        test $status = 2 || fail 'a copy that never came'
        summary | head -1 | grep -q ' · copy · incomplete · .* · removed · ' || fail 'the summary of the copy'
    fi
    remote_gone
done
unset FAKE_STALL
kill "$neighbour" || fail 'cleanup stopped the copy into a neighbour directory'
wait "$neighbour" 2>/dev/null || true
exec 4>&-
rm -r "$TMPDIR/collab-check-old" "$tmp/open"

for stage in test desktop; do
    filter='test(=passes) | test(/does "not" exist/)'
    flags=()
    if [ "$stage" = desktop ]; then
        flags=(--desktop)
        filter="$filter | test(=has_built_cli)"
    fi
    run fail+hang ${flags[@]+"${flags[@]}"} --only "$filter"
    test "$status" = 0 || fail "filtered $stage did not pass"
    summary | head -1 | grep -F " · $stage · passed · " | grep -Fq " · removed · filter: $filter" || fail 'the filtered summary'
    test "$(wc -l <"$(log_dir)/logs/stages" | tr -d ' ')" = 1 || fail 'more than one stage ran'
    grep -Eq 'PASS .*fx passes$' "$(log_dir)/logs/$stage.log" || fail 'the selected test did not run'
    if [ "$stage" = desktop ]; then
        grep -Eq 'PASS .*fx has_built_cli$' "$(log_dir)/logs/$stage.log" || fail 'the built CLI did not run'
    fi
    "$checker" --summarize "$(log_dir)" | grep -q "^$stage: passed in " || fail 'a filtered summary cannot be read back'
    remote_gone
done

run fail+hang --limit 25
test $status = 1 || fail 'a failure and a hang'
summary | grep -q '^  failed: fx fails$' || fail 'the failed test'
summary | grep -q '^  timed out: fx hangs$' || fail 'the hung test'
summary | grep -q '^test: failed in' || fail 'the test stage'
remote_gone
test -z "$(bundles)" || fail 'the bundle of a failed run'

# A reader that names the remote directory and a program in a neighbour
# directory are not the run's: cleanup leaves them running.
mkdir "$TMPDIR/collab-check-old"
cp "$(command -v sleep)" "$TMPDIR/collab-check-old/sleep"
"$TMPDIR/collab-check-old/sleep" 300 &
neighbour=$!
tail -f /dev/null "$TMPDIR/collab-check/logs/test.log" >/dev/null 2>&1 &
reader=$!
run hang --limit 25
test $status = 2 || fail 'a hang alone'
summary | head -1 | grep -q ' · test · timed out · .* · removed$' || fail 'the timed-out summary'
summary | grep -q '^  timed out: fx hangs$' || fail 'the hung test alone'
! summary | grep -q 'failed' || fail 'the stop counted as a failure'
grep -qx 'collab-check: running fx hangs' "$(log_dir)/logs/test.log" || fail 'the running test was not noted'
kill -0 "$neighbour" "$reader" || fail 'cleanup stopped a process that is not the run'"'"'s'
kill "$neighbour" "$reader"
wait "$neighbour" "$reader" || true
rm -r "$TMPDIR/collab-check-old"
remote_gone

first_log=$(log_dir)
mkdir "$TMPDIR/collab-check"
run pass
test $status = 2 || fail 'a held machine'
summary | grep -q "^busy: $TMPDIR/collab-check exists" || fail 'the held reason'
test -d "$TMPDIR/collab-check" || fail 'the other check lost its directory'
test -s "$first_log/summary" || fail 'the second run deleted the logs of the first'
rmdir "$TMPDIR/collab-check"

# A remote directory that cannot be removed: the check does not pass.
FAKE_KEEP=1 run pass
test $status = 2 || fail 'a cleanup that failed'
summary | head -1 | grep -q " · cleanup · incomplete · .* · left: directory $TMPDIR/collab-check$" ||
    fail 'the cleanup summary'
rm -r "$TMPDIR/collab-check"

FAKE_BUSY=1 run pass
test $status = 2 || fail 'a machine that builds'
summary | grep -q '^busy: cargo runs there (pid 4242)$' || fail 'the busy reason'
summary | head -1 | grep -q ' · start · incomplete · .* · none$' || fail 'the busy summary'
remote_gone

# Logs as the Windows runner writes them: taskkill gives nextest no time,
# and its FAIL lines for the stopped tests come after the mark.
canned() {
    rm -rf "$tmp/canned"
    mkdir -p "$tmp/canned/logs"
    printf 'fmt 0 1 0\nclippy 0 9 0\ntest %s\n' "${1:-124 60 1}" >"$tmp/canned/logs/stages"
    cat >"$tmp/canned/logs/test.log"
    status=0
    "$checker" --summarize "$tmp/canned" >"$tmp/stdout" 2>&1 || status=$?
}
canned <<'EOF'
    Starting 5 tests across 2 binaries
        PASS [   0.010s] (1/5) collab a::passes
        FAIL [   0.020s] (2/5) collab a::fails
        SLOW [> 30.000s] (───) collab a::slow
collab-check: running collab a::slow
collab-check: running collab-cli b::fresh
collab-check: deadline
        FAIL [  40.000s] (3/5) collab a::slow
EOF
test $status = 1 || fail 'a failure before the limit and a stop after it'
grep -qx '  failed: collab a::fails' "$tmp/stdout" || fail 'the failure before the limit'
grep -qx '  timed out: collab a::slow' "$tmp/stdout" || fail 'the FAIL the stop made'
grep -qx '  timed out: collab-cli b::fresh' "$tmp/stdout" || fail 'the test with no line yet'
grep -qx '  no result: 1 more tests' "$tmp/stdout" || fail 'the tests that did not start'
canned <<'EOF'
    Starting 3 tests across 1 binary
        PASS [   0.010s] (1/3) collab a::passes
collab-check: running collab a::slow
collab-check: running collab a::quick
collab-check: deadline
        PASS [   1.000s] (2/3) collab a::quick
        FAIL [  40.000s] (3/3) collab a::slow
EOF
test $status = 2 || fail 'only a stop after the limit'
grep -qx '  timed out: collab a::slow' "$tmp/stdout" || fail 'the stopped test'
! grep -q 'failed: ' "$tmp/stdout" || fail 'the stop counted as a failure'
! grep -q 'a::quick' "$tmp/stdout" || fail 'a test that passed at the stop counted as timed out'
# All tests passed, but a failed sign-in stopped the run.
canned '126 60 0' <<'EOF'
    Starting 1 test across 1 binary
        PASS [   0.010s] (1/1) collab a::passes
EOF
test $status = 1 || fail 'a run with a failed sign-in passed'
echo 'remote-check: all cases pass'
