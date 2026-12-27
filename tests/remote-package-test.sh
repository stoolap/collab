#!/bin/sh
# Exercise tests/remote-package.sh with a fake `ssh mac` that runs on this
# machine and a fake package script. No crate is compiled.
set -eu
root=$(cd "$(dirname "$0")/.." && pwd)
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
mkdir "$tmp/bin" "$tmp/home" "$tmp/repo" "$tmp/repo/desktop"
cat >"$tmp/bin/ssh" <<EOF
#!/bin/bash
while [ "\${1:0:1}" = - ]; do
    case \$1 in -o) shift 2 ;; *) shift ;; esac
done
test "\$1" = mac || exit 255
shift
export HOME='$tmp/home'
cd
exec bash -c "\$*"
EOF
cat >"$tmp/bin/pgrep" <<'EOF'
#!/bin/sh
[ -z "${FAKE_BUSY:-}" ] || echo 4242
EOF
cat >"$tmp/bin/rustc" <<'EOF'
#!/bin/sh
echo "${FAKE_RUSTC:-rustc 1}"
EOF
cat >"$tmp/bin/npm" <<'EOF'
#!/bin/sh
bin=$HOME/collab-package-cache/bundler/node_modules/.bin
mkdir -p "$bin"
printf '#!/bin/sh\necho tauri-cli 2.0.0\n' >"$bin/tauri"
chmod +x "$bin/tauri"
echo 'fake npm install'
EOF
printf '#!/bin/sh\n' >"$tmp/bin/codesign"
cat >"$tmp/bin/cargo" <<'EOF'
#!/bin/sh
set -eu
[ "$*" = "build --locked --release --bin collab-desktop --features packaged,trial-docker-cli --target-dir $PWD/target/macos" ]
printf 'trial desktop\n' >target/macos/release/collab-desktop
EOF
chmod +x "$tmp/bin/"*
export PATH="$tmp/bin:$PATH"

# Stands for cargo: a crate from outside compiles only into an empty target,
# the repository's own crate only when its source is newer than the last build.
mkdir -p "$tmp/repo/desktop/package"
cat >"$tmp/repo/desktop/package/package-macos.sh" <<'EOF'
[ "$(tauri --version)" = 'tauri-cli 2.0.0' ] || exit 1
cd "$(dirname "$0")/.."
case $CARGO_HOME in */collab-package-cache/cargo) ;; *) exit 1 ;; esac
app=target/macos/release/bundle/macos/Collab.app
[ -e target/dep ] || { echo '   Compiling dep v1.0.0'; touch target/dep; }
if [ ! -e target/own ] || [ ../source -nt target/own ]; then
    echo "   Compiling collab v0.0.0 ($PWD)"
    cp ../source target/own
fi
! grep -q fail ../source || exit 1
! grep -q hang ../source || sleep 300
mkdir -p "$app/Contents/MacOS"
cp target/own "$app/own"
EOF
cd "$tmp/repo"
git init -q -b main
git config user.name Test
git config user.email test@example.invalid
git config commit.gpgsign false
commit() {
    echo "$1" >source
    git add -A
    GIT_COMMITTER_DATE="$2" git commit -qm "$1"
}
commit old 2020-01-01T00:00:00Z
commit new 2021-01-01T00:00:00Z
commit fail 2022-01-01T00:00:00Z
commit hang 2023-01-01T00:00:00Z

cache=$tmp/home/collab-package-cache
trial=$tmp/home/collab-package-trial
status=0
run() {
    status=0
    sha=$1; shift
    sh "$root/tests/remote-package.sh" mac "$sha" "$tmp/out" "$@" >"$tmp/stdout" 2>&1 || status=$?
}
fail() {
    echo "FAIL: $1 (exit $status)" >&2
    cat "$tmp/stdout" >&2
    exit 1
}
has() { grep -q "$1" "$tmp/stdout" || fail "$2"; }
built() {
    [ "$status" = 0 ] || fail "$2"
    has "$3 crates from outside" "$2: the count"
    [ "$(tar -xzOf "$tmp/out/Collab.app.tgz" Collab.app/own)" = "$1" ] || fail "$2: another commit's package"
    [ ! -e "$trial" ] || fail "$2: the trial folder is left"
}

run HEAD~2
built new 'the first build' 1
has '^cache: [0-9]* MB' 'the cache size'
run HEAD~2
built new 'the same commit again' 0
! grep -q 'fake npm install' "$tmp/stdout" || fail 'the Tauri CLI came twice'
sleep 1
run HEAD~3
built old 'an older commit after a newer one' 0

printf '\177ELF\002\001\000\000\000\000\000\000\000\000\000\000\003\000\267\000' >"$tmp/arm-cli"
FAKE_BUSY=1 run HEAD~2 --linux-cli x86_64 "$tmp/arm-cli"
[ "$status" = 2 ] || fail 'the wrong architecture'
has 'not a .* ELF for x86_64' 'the wrong architecture was rejected before SSH'
FAKE_BUSY=1 run HEAD~2 --linux-cli aarch64 "$tmp/bin/cargo"
[ "$status" = 2 ] || fail 'a script is not an ELF'
has 'not a .* ELF for aarch64' 'the script was rejected before SSH'
run HEAD~2 --linux-cli aarch64 "$tmp/arm-cli"
built new 'the trial package' 0
tar -xzOf "$tmp/out/Collab.app.tgz" Collab.app/Contents/Resources/docker-cli/collab-aarch64 | cmp - "$tmp/arm-cli" || fail 'the package has another Linux CLI'
[ "$(tar -xzOf "$tmp/out/Collab.app.tgz" Collab.app/Contents/MacOS/collab-desktop)" = 'trial desktop' ] || fail 'the app was not rebuilt with the trial feature'

run HEAD~1
[ "$status" = 1 ] || fail 'a build that fails'
[ ! -e "$trial" ] || fail 'the trial folder of a failed build'
[ ! -e "$tmp/out/Collab.app.tgz" ] || fail 'the last package after a failed build'
[ -e "$cache/target/dep" ] || fail 'a failed build lost the cache'

mkdir "$cache/for-semih"
printf 'old package\n' >"$cache/for-semih/Collab.app.tgz"
touch "$cache/.old-toolchain"
FAKE_RUSTC='rustc 2' run HEAD~2
built new 'another rustc' 1
has '^cache: emptied, rustc changed$' 'the reason'
[ "$(cat "$cache/for-semih/Collab.app.tgz")" = 'old package' ] || fail 'the rustc reset lost the old package'
[ ! -e "$cache/.old-toolchain" ] || fail 'the rustc reset left an old entry'
FAKE_RUSTC='rustc 2'
export FAKE_RUSTC
touch "$cache/.old-size"
dd if=/dev/zero of="$cache/for-semih/large" bs=1M count=3 status=none
mkdir "$tmp/tests"
cp "$root/tests/remote-package.sh" "$root/tests/remote-package-run.ps1" "$tmp/tests/"
sed 's/^limit_mb=.*/limit_mb=2/' "$root/tests/remote-package-run.sh" >"$tmp/tests/remote-package-run.sh"
status=0
sh "$tmp/tests/remote-package.sh" mac HEAD~2 "$tmp/out" >"$tmp/stdout" 2>&1 || status=$?
built new 'a cache over its limit' 1
has '^cache: emptied, .* over the limit' 'the limit'
has '^cache: kept for-semih above the 2 MB limit$' 'the kept package size'
[ "$(cat "$cache/for-semih/Collab.app.tgz")" = 'old package' ] || fail 'the size reset lost the old package'
[ ! -e "$cache/.old-size" ] || fail 'the size reset left an old entry'

FAKE_BUSY=1 run HEAD~2
[ "$status" = 2 ] || fail 'a machine that builds'
has '^busy: cargo runs there (pid 4242)$' 'the busy reason'
mkdir "$trial"
run HEAD~2
[ "$status" = 2 ] || fail 'a second run'
has '^busy: .* another run builds' 'the reason of the second run'
[ -d "$trial" ] || fail 'the second run removed the folder of the first'
rmdir "$trial"

touch "$tmp/empty-licenses.txt"
for licenses in "$tmp/missing-licenses.txt" "$tmp/empty-licenses.txt"; do
    status=0
    sh "$root/tests/remote-package.sh" win HEAD "$tmp/out" --rust-licenses "$licenses" >"$tmp/stdout" 2>&1 || status=$?
    [ "$status" = 2 ] || fail 'a missing or empty Windows Rust licence file'
    has '^The desktop Rust licence file is missing or empty\.$' 'refusal before SSH'
done

# No argument makes the helper empty another folder of the home.
mkdir -p "$trial/src/desktop" "$tmp/home/other"
echo mine >"$tmp/home/other/file"
for name in other ''; do
    ! HOME="$tmp/home" bash "$root/tests/remote-package-run.sh" collab-package-trial "$name" >"$tmp/stdout" 2>&1 ||
        fail 'a build without a source'
    [ "$(cat "$tmp/home/other/file" 2>/dev/null)" = mine ] || fail "the argument '$name' emptied another folder"
    rm -f "$trial/src/desktop/target"
done
rm -r "$trial"

# An interrupted run stops its build and keeps the cache.
sh "$root/tests/remote-package.sh" mac HEAD "$tmp/out" >"$tmp/stdout" 2>&1 &
pid=$!
n=0
until [ -s "$trial/build.pgid" ] && [ "$(cat "$cache/target/own" 2>/dev/null)" = hang ]; do
    n=$((n + 1))
    [ "$n" -lt 100 ] || fail 'the hanging build did not start'
    sleep 0.1
done
group=$(cat "$trial/build.pgid")
sleep 0.5
# The shell runs its trap after the pipe of the build ends: stop the ssh too, as Ctrl+C does.
kill -TERM "$pid"
pkill -TERM -P "$pid"
status=0
wait "$pid" || status=$?
[ "$status" != 0 ] || fail 'an interrupted run'
[ ! -e "$trial" ] || fail 'the trial folder of an interrupted run'
! kill -0 -- "-$group" 2>/dev/null || fail 'the interrupted build still runs'
[ -e "$cache/target/dep" ] || fail 'an interrupted run lost the cache'

# A release, a signed build and the remote check start clean.
if git -C "$root" grep -n -E 'collab-package-cache|remote-package|trial-docker-cli' -- \
    .github/workflows desktop/package 'desktop/*.sh' 'desktop/*.ps1' 'tests/remote-check*'; then
    fail 'a clean build uses trial packaging'
else
    [ "$?" = 1 ] || fail 'the release packaging check did not run'
fi
echo 'remote-package: all cases pass'
