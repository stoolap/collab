#!/usr/bin/env bash
# Compare one ignored Collab library test on two commits without changing either checkout.
set -euo pipefail
export LC_ALL=C

die() { printf 'bench-compare: %s\n' "$*" >&2; exit 1; }
usage() {
    echo 'Usage: bash tests/bench-compare.sh --cpu N --loops N [--base main] [--head HEAD] [--patch FILE] TEST'
}
base=main head=HEAD patch= cpu= loops=
while [[ ${1:-} == --* ]]; do
    [[ $1 != --help ]] || { usage; exit; }
    [[ $# -ge 2 ]] || die "missing value for $1"
    case "$1" in
        --cpu) cpu=$2 ;;
        --loops) loops=$2 ;;
        --base) base=$2 ;;
        --head) head=$2 ;;
        --patch) patch=$2 ;;
        *) die "unknown option: $1" ;;
    esac
    shift 2
done
[[ $# == 1 && $1 != -* && $cpu =~ ^[0-9]+$ && $loops =~ ^[1-9][0-9]*$ ]] || { usage >&2; exit 1; }
test_name=$1
[[ $(uname -s) == Linux ]] || die 'Linux is required for taskset and perf.'
for tool in cargo jq perf taskset flock; do
    command -v "$tool" >/dev/null || die "install $tool first"
done
taskset -c "$cpu" true || die "cannot pin to CPU $cpu"
base=$(git rev-parse --verify --end-of-options "$base^{commit}")
head=$(git rev-parse --verify --end-of-options "$head^{commit}")
if [[ -n $patch ]]; then
    [[ -r $patch ]] || die "cannot read patch: $patch"
    patch=$(realpath -- "$patch")
fi

# Keep one source path and target so Cargo can reuse its debug dependencies.
umask 077
private_cache() {
    mkdir -m 700 -- "$1" 2>/dev/null || [[ -d $1 ]] || return 1
    [[ ! -L $1 && -O $1 && $(stat -c %a -- "$1") == 700 ]]
}

cache=
member_target='^(/(.*/)?collab-'$UID'/[^/]+-[0-9a-f]{8})/[a-z0-9_-]{1,32}/target/?$'
if [[ ${CARGO_TARGET_DIR:-} =~ $member_target ]]; then
    root=${BASH_REMATCH[1]}
    # A dot keeps the cache name distinct from all member names.
    if [[ -d $root && ! -L $root && -O $root ]] && private_cache "$root/.bench"; then
        cache=$root/.bench
        export CARGO_BUILD_BUILD_DIR="$cache/target"
    else
        printf 'bench-compare: cannot use %s/.bench; use the unmanaged cache\n' "$root" >&2
    fi
fi
if [[ -z $cache ]]; then
    cache=$(realpath -- "${TMPDIR:-/tmp}")/collab-bench-$UID
    private_cache "$cache" || die "not a private directory: $cache"
fi
[[ ! -L $cache/lock && ! -L $cache/target ]] || die "cache lock or target is a link: $cache"
exec 9<>"$cache/lock"
flock -n 9 || die "another comparison is using $cache"
touch -- "$cache/lock"
export CARGO_TARGET_DIR="$cache/target"

probe() {
    local bin=$1 n=$2 count
    COLLAB_BENCH_LOOPS=$n taskset -c "$cpu" perf stat -x ';' -e instructions:u -o "$cache/perf" -- \
        "$bin" --quiet --ignored --exact --nocapture "$test_name" > "$cache/test.out" || {
        cat "$cache/test.out" "$cache/perf" >&2
        die "test or perf failed at $n loops"
    }
    # On hybrid CPUs perf lists both PMUs, but only the pinned class counts.
    count=$(awk -F ';' '$3 ~ /^(instructions:u|cpu_(core|atom)\/instructions\/u)$/ && $1 ~ /^[0-9]+$/ && $1 > 0 {
        count++; n=$1
    } END {
        if (count != 1) exit 1
        print n
    }' "$cache/perf") || die 'no usable user CPU instruction count from perf'
    # A probe reports totals for its measured section; do not count its setup.
    awk -v instructions="$count" '$1 == "COLLAB_BENCH" {
        count++; good = NF == 4 && $2 ~ /^[0-9]+$/ && $3 ~ /^[0-9]+$/ && $4 ~ /^[0-9]+$/
        a=$2; b=$3; ns=$4
    } END {
        if (count != 1 || !good) exit 1
        print a, b, ns, instructions
    }' "$cache/test.out" || die 'expected one COLLAB_BENCH line with allocation, byte and nanosecond totals'
}

measure() {
    local sha=$1 name=$2 bin start duration list sample a b ns ins setup i
    rm -rf -- "$cache/src"
    mkdir "$cache/src"
    # Old commit times can make Cargo reuse the previous commit's binary.
    git archive "$sha" | tar -xm -C "$cache/src"
    if [[ -n $patch ]]; then
        (cd "$cache/src" && git apply -- "$patch") || die "measurement patch does not apply to $sha"
    fi
    start=$(date +%s%N)
    bin=$(cd "$cache/src" && cargo nextest list --locked --lib --list-type binaries-only --message-format json |
        jq -er '[."rust-binaries"[]."binary-path"] | if length == 1 then .[0] else error("expected one library binary") end')
    duration=$(($(date +%s%N) - start))
    list=$(cd "$cache/src" && "$bin" --list --ignored --exact "$test_name")
    grep -Fxq -- "$test_name: test" <<< "$list" || die "ignored test not found in $sha: $test_name"
    printf '%s %s: build %.3f s\n' "$name" "$sha" "$(awk -v ns="$duration" 'BEGIN { print ns / 1e9 }')" >&2
    start=$(date +%s%N)
    (
        cd "$cache/src"
        for i in 1 2 3; do
            setup=$(probe "$bin" 0)
            sample=$(probe "$bin" "$loops")
            read -r a b ns ins <<< "$sample"
            awk -v a="$a" -v b="$b" -v ns="$ns" -v ins="$ins" -v setup="${setup##* }" -v n="$loops" 'BEGIN {
                if (ins <= setup || ns <= 0) exit 1
                printf "%.9f %.9f %.9f %.9f\n", a/n, b/n, (ins-setup)/n, ns/n
            }' || die 'test must measure work beyond its zero-loop setup'
        done
    ) > "$cache/$name.samples"
    duration=$(($(date +%s%N) - start))
    printf '%s: probes %.3f s\n' "$name" "$(awk -v ns="$duration" 'BEGIN { print ns / 1e9 }')" >&2
}

# Keep the lock in this shell, not in processes started by Cargo or a probe.
measure "$base" before 9>&-
measure "$head" after 9>&-
printf 'Test: %s | CPU: %s | Loops: %s × 3\nBefore: %s\nAfter:  %s\n' "$test_name" "$cpu" "$loops" "$base" "$head"
awk '
    function order(samples, i, j, t) {
        for (i=1; i<=3; i++) for (j=i+1; j<=3; j++)
            if (samples[i] > samples[j]) { t=samples[i]; samples[i]=samples[j]; samples[j]=t }
    }
    BEGIN {
        split("allocations,bytes,CPU instructions,elapsed ns", names, ",")
        printf "%-22s %-39s %-39s %s\n", "Per iteration", "Before median [min, max]", "After median [min, max]", "Ranges"
    }
    { for (i=1; i<=4; i++) values[i,NR]=$i }
    END {
        for (i=1; i<=4; i++) {
            for (j=1; j<=3; j++) { before[j]=values[i,j]+0; after[j]=values[i,j+3]+0 }
            order(before); order(after)
            delta=after[2]-before[2]; if (delta < 0) delta=-delta
            if (before[3] >= after[1] && after[3] >= before[1]) overlap="overlap"
            else if (delta < before[3]-before[1] || delta < after[3]-after[1]) overlap="delta < spread"
            else overlap="separate"
            printf "%-22s %11.3f [%11.3f, %11.3f] %11.3f [%11.3f, %11.3f] %s\n", names[i], before[2], before[1], before[3], after[2], after[1], after[3], overlap
        }
    }
' "$cache/before.samples" "$cache/after.samples"
