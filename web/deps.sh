# Source this file from the web directory. It copies the web tree to "$work", links the cached
# node_modules, and leaves the shell in "$work". Descriptor 3 protects the selected dependencies
# until it closes. Descriptor 6 protects the automatic run directory and passes to its tools.

if ! command -v node >/dev/null || ! command -v npm >/dev/null; then
    echo 'Web checks need Node.js and npm.' >&2
    exit 1
fi
if ! command -v perl >/dev/null; then
    echo 'Web checks need Perl to lock the dependency cache.' >&2
    exit 1
fi
if ! node -e 'const [major, minor] = process.versions.node.split(".").map(Number); process.exit((major === 22 && minor >= 12) || major === 24 || major >= 26 ? 0 : 1)'; then
    echo 'Web checks need Node.js 22.12+, 24.x, or 26 and later.' >&2
    exit 1
fi

# Keep this separate from older clients that prune under a single exclusive lock.
cache=/tmp/collab-web-deps-$(id -u)
if ! mkdir -m 700 "$cache" 2>/dev/null; then
    [ ! -L "$cache" ] && [ -d "$cache" ] && [ -O "$cache" ] || {
        echo "Cannot use web cache: $cache" >&2
        exit 1
    }
fi

web_lock() {
    perl -MFcntl=:flock -MErrno=EWOULDBLOCK -e '
        my ($fd, $mode) = @ARGV;
        my %modes = (shared => LOCK_SH, exclusive => LOCK_EX, try => LOCK_EX | LOCK_NB);
        open my $lock, "<&=$fd" or die "Open web cache lock: $!\n";
        exit 0 if flock($lock, $modes{$mode});
        exit 1 if $mode eq "try" && $! == EWOULDBLOCK;
        die "Lock web cache: $!\n";
    ' "$@"
}

work=${COLLAB_WEB_BUILD_WORK:-}
run=
web_work_cleanup() {
    [ -z "$run" ] || rm -rf "$run"
}
trap web_work_cleanup EXIT
trap 'exit 1' HUP INT TERM

if [ -z "$work" ]; then
    # No pruner can see an unlocked new run until its lease is in place.
    exec 8>>"$cache/runs.lock"
    web_lock 8 exclusive
    perl tools/prune-runs.pl "$cache"
    run=$(mktemp -d "$cache/run.v2.XXXXXXXX")
    exec 6<"$run"
    web_lock 6 shared
    exec 8>&-
    work=$run/web
    mkdir "$work"
fi

cp package.json package-lock.json tsconfig.json vite.config.ts ./*.html "$work/"
cp -R src tools "$work/"
[ ! -d public ] || cp -R public "$work/"
[ ! -f registry.json ] || cp registry.json "$work/"
[ ! -d fixtures ] || cp -R fixtures "$work/"
export COLLAB_WEB_LOGO="$PWD/../src/tui/logo.svg"
cd "$work"
key=$(node -e 'const hash = require("node:crypto").createHash("sha256"); const fs = require("node:fs"); for (const file of process.argv.slice(1)) hash.update(fs.readFileSync(file)); console.log(hash.update(process.version).digest("hex"))' package.json package-lock.json)
deps=$cache/deps-$key

# Lock files stay put so a reader and a pruner always lock the same inode.
mkdir -p "$cache/locks"
lock=$cache/locks/deps-$key
exec 3>>"$lock"
web_lock 3 shared
if [ ! -d "$deps" ]; then
    # Serialize installation, not readers. Keep the shared lease while waiting so a
    # newly published directory cannot disappear between the recheck and first use.
    exec 5>>"$lock.install"
    web_lock 5 exclusive
    if [ ! -d "$deps" ]; then
        mkdir "$work/install"
        cp package.json package-lock.json "$work/install/"
        (cd "$work/install" && npm ci --ignore-scripts --include=dev --no-audit --no-fund --cache "$work/npm-cache")
        mv "$work/install" "$deps"
    fi
    exec 5>&-
fi
touch "$deps"

# Keep recent keys so two branches can alternate without reinstalling. Never wait for a busy key.
(
    exec 4>>"$cache/prune.lock"
    web_lock 4 try || exit 0
    ls -dt "$cache"/deps-*/ | {
        recent=0
        while IFS= read -r old; do
            recent=$((recent + 1))
            [ "$recent" -gt 3 ] || continue
            (
                old=${old%/}
                exec 5>>"$cache/locks/${old##*/}"
                web_lock 5 try || exit 0
                # Unpublish atomically. An interrupted removal cannot leave a partial cache hit.
                evicted=$work/${old##*/}.evicted
                mv "$old" "$evicted"
                exec 5>&-
                rm -rf "$evicted"
            )
        done
    }
)

ln -s "$deps/node_modules" "$work/node_modules"
