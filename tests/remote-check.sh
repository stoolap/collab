#!/usr/bin/env bash
# Check a commit on a Mac or Windows machine over SSH: cargo fmt, clippy and
# nextest in one temporary directory there, each stage with a time limit.
#
#   tests/remote-check.sh mac|win SHA [--desktop] [--limit SECONDS] [--only FILTER] [--browser PATH] [--jobs N]
#   tests/remote-check.sh --summarize DIR
#
# --desktop runs desktop/check.sh there instead, as the one stage "desktop".
# --only runs nextest with the given filterset, without fmt or clippy.
# --browser names the browser of the browser tests on Windows. The default is
# the first installed one. The Mac takes only Playwright's.
# --jobs bounds the tests that run at the same time on Windows. Use 2 for
# tests that start a browser.
# --limit bounds clippy and nextest each (default 1500 s), or the desktop
# stage; fmt has 120 s.
# The first output line of the summary is "SHA · machine · stage · result ·
# duration · cleanup". The exit status is 0 when every stage passed and the
# remote directory is removed, 1 when a stage failed, 2 when the check did
# not complete (a time limit, a busy machine, a copy or cleanup error). A
# test still running at the nextest limit is "timed out", not "failed". Each
# run keeps its logs in a new directory remote-check-MACHINE-SHA.XXXXXX under
# $COLLAB_SCRATCH (else $TMPDIR). --summarize reads the logs a run brought
# back to DIR and prints its stage results again.
#
# Limits: dependencies go vendored from the local cargo cache; no network,
# install, sudo or settings change on the remote machine; debug builds only.
# --desktop needs Node.js there and takes the locked Web packages from npm.
# The remote directory is removed at the end, also after an error. A second
# run on the same machine stops at once with the reason.
set -euo pipefail

# test_names LOG DEADLINE: "failed NAME" and "timed out NAME" lines from the
# nextest log, then "no result N" for tests the limit stopped unnamed. At the
# limit the runner writes "collab-check: running BINARY TEST" for each test
# that runs, then the deadline mark: what the stop makes nextest write comes
# after the mark, and those tests timed out. A test that passed in the moment
# between the mark and the stop passed. A test is known by its last
# word, as the runner and nextest name its binary differently.
test_names() {
    awk -v deadline="$2" '
        function key(name) { return name ~ / / ? substr(name, match(name, /[^ ]*$/)) : name }
        /^ *Summary \[/ { exit }
        /^collab-check: deadline$/ { late = 1; next }
        /^collab-check: running / {
            name = substr($0, 23)
            if (!(key(name) in ended)) running[key(name)] = name
            next
        }
        /^ *Starting [0-9]+ tests? / { total += $2; next }
        match($0, /^ *[A-Z][A-Z0-9 -]* \[[^]]*\] /) {
            status = substr($0, 1, RLENGTH)
            name = substr($0, RLENGTH + 1)
            sub(/^ */, "", status)
            sub(/ \[.*$/, "", status)
            sub(/^\([^)]*\) /, "", name)
            k = key(name)
            if (status == "SLOW" || status == "TERMINATING" || status ~ /^TRY /) {
                if (!(k in ended)) running[k] = name
                next
            }
            if (k in ended) next
            ended[k] = 1
            count++
            delete running[k]
            if (status == "PASS" || status == "SKIP" || status == "FLAKY" || status == "LEAK") next
            if (late || status == "TIMEOUT") print "timed out " name
            else if (status == "FAIL" || status == "ABORT" || status == "LEAK-FAIL" || status ~ /^SIG/) print "failed " name
        }
        END {
            if (deadline != 1) exit
            for (k in running) { print "timed out " running[k]; count++ }
            if (total > count) print "no result " total - count
        }' "$1" | sort
}

# stage_results DIR: write DIR/details from DIR/logs and set $first (the
# stage that names the summary) and $worst (the result of the whole run).
stage_results() {
    local d=$1 name line rc secs hit result stages='fmt clippy test'
    first=''
    worst=passed
    : >"$d/details"
    [ ! -e "$d/logs/desktop.log" ] || stages=desktop
    if [ -f "$d/selected-stage" ]; then
        read -r stages <"$d/selected-stage"
    fi
    for name in $stages; do
        line=$(grep "^$name " "$d/logs/stages" 2>/dev/null || true)
        if [ -z "$line" ]; then
            echo "$name: no result, see $d/run.log" >>"$d/details"
            result=incomplete
        else
            read -r _ rc secs hit <<<"$line"
            if [[ $name = @(test|desktop) ]] && [ "$rc" != 0 ]; then
                test_names "$d/logs/$name.log" "$hit" >"$d/tests"
                if grep -q '^failed ' "$d/tests"; then result=failed
                elif [ "$hit" = 1 ] || grep -q '^timed out ' "$d/tests"; then result='timed out'
                else result=failed
                fi
            elif [ "$hit" = 1 ]; then result='timed out'
            elif [ "$rc" = 0 ]; then result=passed
            else result=failed
            fi
            echo "$name: $result in ${secs}s" >>"$d/details"
            if [[ $name = @(test|desktop) ]] && [ -s "$d/tests" ]; then
                sed -e 's/^no result \(.*\)/  no result: \1 more tests/' -e 's/^timed out /  timed out: /' \
                    -e 's/^failed /  failed: /' "$d/tests" >>"$d/details"
            elif [ "$result" = failed ]; then
                grep -m 10 -E '^(error|Diff in|warning)' "$d/logs/$name.log" | sed 's/^/  /' >>"$d/details" || true
            fi
        fi
        if [ "$result" = failed ] && [ "$worst" != failed ]; then
            worst=failed
            first=$name
        elif [ "$result" != passed ] && [ "$worst" = passed ]; then
            worst=$result
            first=$name
        fi
    done
}

# exit_status RESULT: 0 passed, 1 failed, 2 not completed.
exit_status() {
    case $1 in passed) echo 0 ;; failed) echo 1 ;; *) echo 2 ;; esac
}

usage() {
    echo 'usage: tests/remote-check.sh mac|win SHA [--desktop] [--limit SECONDS] [--only FILTER] [--browser PATH] [--jobs N]' >&2
    echo '       tests/remote-check.sh --summarize DIR' >&2
    exit 2
}
if [ "${1:-}" = --summarize ]; then
    [ $# -eq 2 ] && [ -d "$2" ] || usage
    stage_results "$2"
    cat "$2/details"
    exit "$(exit_status "$worst")"
fi
[ $# -ge 2 ] || usage
host=$1
commit=$2
shift 2
case $host in mac | win) ;; *) usage ;; esac
desktop=false
if [ "${1:-}" = --desktop ]; then
    desktop=true
    shift
fi
limit=1500
filter=''
browser=''
jobs=0
while [ $# -ne 0 ]; do
    [ $# -ge 2 ] || usage
    case $1 in
        --limit) [[ $2 =~ ^[1-9][0-9]*$ ]] || usage; limit=$2 ;;
        --only) [[ -n $2 && $2 != *[$'\r\n']* ]] || usage; filter=$2 ;;
        --browser) [[ $host = win && -n $2 && $2 != *[$'\r\n']* ]] || usage; browser=$2 ;;
        --jobs) [[ $host = win && $2 =~ ^[1-9][0-9]*$ ]] || usage; jobs=$2 ;;
        *) usage ;;
    esac
    shift 2
done
here=$(cd "$(dirname "$0")" && pwd)
sha=$(git rev-parse --verify "$commit^{commit}")
short=${sha:0:8}
base=${COLLAB_SCRATCH:-${TMPDIR:-/tmp}}
mkdir -p "$base"
# A killed run leaves its bundle (about 400 MB). Its name ends in the run's process id.
# $base can be the shared /tmp: take only this user's real directories with a run's exact names.
for old in "$base/remote-check-$host-"*/stage.*; do
    run=${old%/*}
    [[ ${run##*/} =~ ^remote-check-$host-[0-9a-f]{8}\.[A-Za-z0-9]{6}$ && ${old##*/} =~ ^stage\.[1-9][0-9]*$ ]] || continue
    [ ! -L "$run" ] && [ ! -L "$old" ] && [ -d "$old" ] && [ -O "$run" ] && [ -O "$old" ] || continue
    kill -0 "${old##*.}" 2>/dev/null || rm -rf -- "$old"
done
out=$(mktemp -d "$base/remote-check-$host-$short.XXXXXX")
stage_dir=$out/stage.$$
mkdir "$stage_dir"
if [ -n "$filter" ]; then
    printf '%s' "$filter" >"$stage_dir/filter"
    if "$desktop"; then echo desktop; else echo test; fi >"$out/selected-stage"
fi
if [ -n "$browser" ]; then printf '%s' "$browser" >"$stage_dir/browser"; fi
remote=''
cleaned='none'
ssh_opts=(-T -o LogLevel=ERROR -o BatchMode=yes -o ConnectTimeout=8 -o ServerAliveInterval=30 -o ServerAliveCountMax=4)
# A copy can start again, so it gives a silent connection up after 30 s. ssh takes the first value of an option.
copy_opts=(-o ServerAliveInterval=10 -o ServerAliveCountMax=3 "${ssh_opts[@]}")
copy_tries=3

# on_host SCRIPT: run SCRIPT on the machine.
on_host() {
    if [ "$host" = win ]; then
        ssh "${ssh_opts[@]}" win "powershell.exe -NoProfile -NonInteractive -EncodedCommand $(
            printf '$ProgressPreference = "SilentlyContinue"\n%s' "$1" | iconv -f UTF-8 -t UTF-16LE | base64 | tr -d '\n')"
    else
        printf '%s\n' "$1" | ssh "${ssh_opts[@]}" "$host" 'bash -s'
    fi
}

# stop_copy: the script that stops the tar of a copy on the machine. The
# machine does not notice a dead connection, so that tar waits for more.
stop_copy() {
    if [ "$host" = win ]; then
        echo "foreach (\$p in @(Get-CimInstance Win32_Process -Filter \"Name = 'tar.exe'\")) {
    if (\$p.CommandLine -and \$p.CommandLine.TrimEnd().EndsWith(' -xzf - -C \"$remote\"', [StringComparison]::Ordinal)) {
        Stop-Process -Id \$p.ProcessId -Force -ErrorAction SilentlyContinue
    }
}"
    else
        echo "dir=$(printf '%q' "$remote")
ps -axo pid=,command= | while read -r p command; do [ \"\$command\" != \"tar -xzf - -C \$dir\" ] || kill -KILL \"\$p\"; done"
    fi
}

# Stop this run (its job on Windows, its process group on macOS), remove
# the directory and report anything that is left.
remove_remote() {
    [ -n "$remote" ] || return 0
    local r
    if [ "$host" = win ]; then
        r=$(on_host "\$ErrorActionPreference = 'Stop'
\$dir = '$remote'
\$file = Join-Path \$dir 'runner.pid'
if ((Test-Path -LiteralPath \$file) -and ([IO.File]::ReadAllText(\$file) -match '^([0-9]+) ([0-9]+)$')) {
    \$p = Get-Process -Id ([int]\$Matches[1]) -ErrorAction SilentlyContinue
    \$started = [long]\$Matches[2]
    if (\$p -and \$p.ProcessName -eq 'powershell') {
        try {
            # Keep the handle open from the identity check through the kill.
            \$null = \$p.Handle
            if (\$p.StartTime.ToUniversalTime().Ticks -eq \$started -and -not \$p.HasExited) {
                \$p.Kill()
                \$null = \$p.WaitForExit(10000)
            }
        } catch {
            if (-not \$p.HasExited) { throw }
        } finally { \$p.Dispose() }
    }
}
$(stop_copy)
Start-Sleep -Seconds 1
# Remove-Item stops at a path that is too long for it.
\$ErrorActionPreference = 'Continue'
if (Test-Path -LiteralPath \$dir) { cmd.exe /d /c rmdir /s /q \$dir }
\$left = @(Get-Process cargo, rustc, cargo-nextest, clippy-driver -ErrorAction SilentlyContinue |
    ForEach-Object { \$_.ProcessName + ':' + \$_.Id })
\$remaining = @()
if (Test-Path -LiteralPath \$dir) { \$remaining += 'directory ' + \$dir }
if (\$left.Count) { \$remaining += 'unverified processes ' + (\$left -join ', ') }
if (\$remaining.Count) { 'left: ' + (\$remaining -join '; ') }
else { 'removed' }" | tr -d '\r') || r='left: unknown, ssh failed'
    else
        r=$(on_host "$(stop_copy)
owned() { ps -axo pid=,command= | while read -r p exe _; do case \$exe in \"\$dir/\"*) echo \"\$p\" ;; esac; done; }
runner=\$(cat \"\$dir/runner.pid\" 2>/dev/null) && case \$(ps -o comm= -p \"\$runner\") in *bash) kill -KILL \"\$runner\" ;; esac
group=\$(cat \"\$dir/stage.pgid\" 2>/dev/null) && kill -KILL -- \"-\$group\" 2>/dev/null
ids=\$(owned)
[ -z \"\$ids\" ] || kill -KILL \$ids 2>/dev/null
sleep 1
rm -rf -- \"\$dir\"
left=\$( (owned; [ -n \"\$group\" ] && ps -axo pgid= | awk -v g=\"\$group\" '\$1 == g') | wc -l | tr -d ' ')
if [ -e \"\$dir\" ]; then echo \"left: directory \$dir\"
elif [ \"\$left\" != 0 ]; then echo \"left: \$left processes\"
else echo removed; fi") || r='left: unknown, ssh failed'
    fi
    cleaned=${r##*$'\n'}
    remote=''
}

finish_early() {
    local rc=$?
    remove_remote
    case $cleaned in left:*) echo "$cleaned" >&2 ;; esac
    rm -rf -- "$stage_dir"
    exit "$rc"
}
trap finish_early EXIT
trap 'exit 130' INT TERM

# report STAGE RESULT: write the summary and leave with its exit status. A
# check whose remote directory was not removed does not pass.
report() {
    local stage=$1 result=$2
    remove_remote
    if [ "$result" = passed ] && [ "$cleaned" != removed ]; then
        stage=cleanup
        result=incomplete
    fi
    {
        printf '%s · %s · %s · %s · %ss · %s' "$short" "$host" "$stage" "$result" "$SECONDS" "$cleaned"
        if [ -n "$filter" ]; then printf ' · filter: %s' "$filter"; fi
        printf '\n'
        cat "$out/copy" "$out/details" 2>/dev/null || true
        echo "log: $out"
    } | tee "$out/summary"
    rm -rf -- "$stage_dir"
    trap - EXIT
    exit "$(exit_status "$result")"
}

# Bundle the commit with vendored dependencies.
mkdir "$stage_dir/src"
git archive "$sha" | tar -xf - -C "$stage_dir/src"
crate=$stage_dir/src
if "$desktop"; then crate=$crate/desktop; fi
if ! (cd "$crate" && CARGO_NET_OFFLINE=true cargo vendor --locked -q "$stage_dir/vendor" >/dev/null) \
    2>"$out/bundle.log"; then
    echo "bundle: cargo vendor failed, see $out/bundle.log" >"$out/details"
    report bundle incomplete
fi
mkdir -p "$stage_dir/vendor"
cp "$here/remote-check-run.sh" "$stage_dir/run.sh"
cp "$here/remote-check-run.ps1" "$stage_dir/run.ps1"

# Take the machine: stop when a cargo runs there or another check holds it.
if [ "$host" = win ]; then
    lock=$(on_host "\$ErrorActionPreference = 'Stop'
\$busy = @(Get-Process cargo, rustc, cargo-nextest, clippy-driver -ErrorAction SilentlyContinue)
if (\$busy.Count) { 'busy: cargo runs there (pid ' + ((\$busy | ForEach-Object { \$_.Id }) -join ' ') + ')'; exit }
\$dir = Join-Path ([IO.Path]::GetTempPath()) 'collab-check'
if (Test-Path -LiteralPath \$dir) { 'busy: ' + \$dir + ' exists since ' + (Get-Item -LiteralPath \$dir).CreationTime.ToString('s') + '; another check runs, or a killed one left it'; exit }
New-Item -Type Directory -Path \$dir | Out-Null
'dir: ' + \$dir" | tr -d '\r') || lock='busy: ssh failed'
else
    lock=$(on_host 'busy=$(pgrep -x "cargo|rustc|cargo-nextest|clippy-driver" | tr "\n" " ")
if [ -n "$busy" ]; then echo "busy: cargo runs there (pid ${busy% })"; exit; fi
# not in $TMPDIR: under the long one of macOS a test'"'"'s socket path is too long
dir=${REMOTE_CHECK_TMP:-/tmp}/collab-check
if ! mkdir -m 700 "$dir" 2>/dev/null; then
    echo "busy: $dir exists since $(ls -ld "$dir" | awk "{print \$6, \$7, \$8}"); another check runs, or a killed one left it"; exit
fi
# /tmp is a link on macOS, and Tauri refuses to restart a program behind one
echo "dir: $(cd "$dir" && pwd -P)"') || lock='busy: ssh failed'
fi
lock=${lock##*$'\n'}
case $lock in
'dir: '*) remote=${lock#dir: } ;;
*)
    echo "$lock" >"$out/details"
    report start incomplete
    ;;
esac
echo "$short on $host in $remote"

unpack="tar -xzf - -C \"$remote\""
# No shell that waits for tar stays behind.
if [ "$host" = mac ]; then unpack="exec $unpack"; fi
for ((try = 1; ; try++)); do
    copied=(0 0)
    tar -czf - -C "$stage_dir" . | ssh "${copy_opts[@]}" "$host" "$unpack" || copied=("${PIPESTATUS[@]}")
    [ "${copied[*]}" != '0 0' ] || break
    # 255 is ssh's own error. Every other failure would come again.
    if [ "${copied[1]}" = 255 ]; then
        echo "copy: the connection stalled or was lost, try $try of $copy_tries" | tee -a "$out/copy"
        if [ "$try" -lt "$copy_tries" ]; then
            on_host "$(stop_copy)" || true
            continue
        fi
    fi
    echo 'copy: the bundle did not reach the machine' >"$out/details"
    report copy incomplete
done

if [ "$host" = win ]; then
    # The execution policy may refuse a script file: run its text instead.
    on_host "& ([scriptblock]::Create([IO.File]::ReadAllText('$remote\\run.ps1'))) -Dir '$remote' -FmtLimit 120 -BuildLimit $limit -Jobs $jobs$("$desktop" && echo ' -Desktop')" | tr -d '\r' | tee "$out/run.log" || true
else
    on_host "dir=$(printf '%q' "$remote") desktop=$desktop fmt_limit=120 build_limit=$limit
$(cat "$stage_dir/run.sh")" | tee "$out/run.log" || true
fi
ssh "${ssh_opts[@]}" "$host" "tar -cf - -C \"$remote\" logs" | tar -xf - -C "$out" 2>/dev/null || true

stage_results "$out"
if [ -f "$out/selected-stage" ]; then read -r selected <"$out/selected-stage"; else selected=test; fi
report "${first:-$selected}" "$worst"
