# Sourced by check.sh and day.sh from the web directory. It checks the tools, takes the dependency
# cache's lock on descriptor 3, copies the web tree to "$work" and links the cached node_modules
# there; it ends in "$work". The lock holds until descriptor 3 closes; "$work" goes on exit.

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

cache=/tmp/collab-web-$(id -u)
if ! mkdir -m 700 "$cache" 2>/dev/null; then
    [ ! -L "$cache" ] && [ -d "$cache" ] && [ -O "$cache" ] || {
        echo "Cannot use web cache: $cache" >&2
        exit 1
    }
fi

# Keep descriptor 3 open while the dependencies are in use. Other runs cannot prune them.
exec 3>>"$cache/lock"
perl -e 'open my $lock, "<&=3" or die "Open web cache lock: $!\n"; flock $lock, 2 or die "Lock web cache: $!\n"'
work=$(mktemp -d "$cache/run.XXXXXXXX")
trap 'rm -rf "$work"' EXIT
trap 'exit 1' HUP INT TERM

cp package.json package-lock.json tsconfig.json vite.config.ts ./*.html "$work/"
cp -R src "$work/"
[ ! -f registry.json ] || cp registry.json "$work/"
[ ! -d fixtures ] || cp -R fixtures "$work/"
cd "$work"
key=$(node -e 'const hash = require("node:crypto").createHash("sha256"); const fs = require("node:fs"); for (const file of process.argv.slice(1)) hash.update(fs.readFileSync(file)); console.log(hash.update(process.version).digest("hex"))' package.json package-lock.json)
deps=$cache/deps-$key
if [ ! -d "$deps" ]; then
    mkdir "$work/install"
    cp package.json package-lock.json "$work/install/"
    (cd "$work/install" && npm ci --ignore-scripts --include=dev --no-audit --no-fund --cache "$work/npm-cache")
    mv "$work/install" "$deps"
fi
for old in "$cache"/deps-*; do
    [ "$old" = "$deps" ] || rm -rf "$old"
done

ln -s "$deps/node_modules" "$work/node_modules"
