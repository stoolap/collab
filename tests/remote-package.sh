#!/bin/sh
# Build a trial desktop package of a commit on a Mac or Windows machine over SSH.
#
#   collab lock mac -- sh tests/remote-package.sh mac COMMIT OUT_DIR [--linux-cli ARCH FILE]
#   collab lock win -- sh tests/remote-package.sh win COMMIT OUT_DIR [--rust-licenses FILE]
#
# OUT_DIR gets Collab.app.tgz (ad hoc signature) or Collab-setup.exe (unsigned
# NSIS installer), and build.log. `git stash create` prints a commit for
# changes that are not committed yet.
#
# The machine keeps one folder, ~/collab-package-cache: the cargo target and
# registry, npm's downloads and the Tauri CLI. Crates that did not change are
# not compiled again. Cache resets leave its for-semih/ packages alone.
# The source goes to ~/collab-package-trial, always the
# same path, so cargo replaces the last build of collab and does not add one.
# That folder is removed at the end, also when the build fails.
#
# Do not use this for a release or a signed package: those start clean.
set -eu

usage() {
    echo 'usage: sh tests/remote-package.sh mac|win COMMIT OUT_DIR [--linux-cli ARCH FILE (Mac) | --rust-licenses FILE (Windows)]' >&2
    exit 2
}
[ $# -ge 3 ] || usage
host=$1
case $host in
mac) package=Collab.app.tgz ;;
win) package=Collab-setup.exe ;;
*) usage ;;
esac
here=$(cd "$(dirname "$0")" && pwd)
sha=$(git rev-parse --verify "$2^{commit}")
out=$3
trial=collab-package-trial
linux_arch=
rust_licenses=
case $# in
3) ;;
5)
    [ "$host" = win ] && [ "$4" = --rust-licenses ] || usage
    rust_licenses=$5
    [ -f "$rust_licenses" ] && [ -s "$rust_licenses" ] || { echo 'The desktop Rust licence file is missing or empty.' >&2; exit 2; }
    ;;
6)
    [ "$host" = mac ] && [ "$4" = --linux-cli ] || usage
    linux_arch=$5 linux_cli=$6
    case $linux_arch in x86_64|aarch64) ;; *) usage ;; esac
    if [ ! -f "$linux_cli" ] || [ ! -r "$linux_cli" ]; then
        echo "Cannot read the Linux collab for $linux_arch." >&2
        exit 2
    fi
    header=$(od -An -v -N 20 -tx1 <"$linux_cli" | tr -d '[:space:]')
    if [ "${#header}" -ne 40 ]; then header=; fi
    case $linux_arch:$header in
        x86_64:7f454c460201*3e00|aarch64:7f454c460201*b700) ;;
        *) echo "The Linux collab is not a 64-bit little-endian ELF for $linux_arch." >&2; exit 2 ;;
    esac
    ;;
*) usage ;;
esac
mkdir -p "$out"
rm -f "$out/$package" "$out/build.log"

ssh_to() {
    ssh -T -o LogLevel=ERROR -o BatchMode=yes -o ConnectTimeout=8 -o ServerAliveInterval=30 -o ServerAliveCountMax=4 "$host" "$@"
}

# on_host SCRIPT: run SCRIPT in the home folder of the machine.
on_host() {
    if [ "$host" = win ]; then
        ssh_to "powershell.exe -NoProfile -NonInteractive -EncodedCommand $(
            printf '$ProgressPreference = "SilentlyContinue"\n%s' "$1" | iconv -f UTF-8 -t UTF-16LE | base64 | tr -d '\n')" </dev/null | tr -d '\r'
    else
        printf '%s\n' "$1" | ssh_to 'bash -s'
    fi
}

# Stop what the build still runs, then remove the trial folder. The link to
# the kept target goes first, so that no removal can follow it.
remove_trial() {
    if [ "$host" = win ]; then
        on_host "\$dir = Join-Path \$HOME '$trial'
\$file = Join-Path \$dir 'build.pid'
if (Test-Path -LiteralPath \$file) {
    \$p = Get-Process -Id ([int](Get-Content -LiteralPath \$file)) -ErrorAction SilentlyContinue
    if (\$p -and \$p.ProcessName -eq 'powershell') { & \"\$env:SystemRoot\System32\taskkill.exe\" /PID \$p.Id /T /F *> \$null; Start-Sleep 1 }
}
\$link = Join-Path \$dir 'src\desktop\target'
if (Test-Path -LiteralPath \$link) { [IO.Directory]::Delete(\$link) }
if (-not (Test-Path -LiteralPath \$link)) { cmd.exe /d /c rmdir /s /q \$dir }
if (Test-Path -LiteralPath \$dir) { 'left: ' + \$dir } else { 'removed' }"
    else
        on_host "dir=\$HOME/$trial
group=\$(cat \"\$dir/build.pgid\" 2>/dev/null) && kill -KILL -- \"-\$group\" 2>/dev/null && sleep 1
rm -f \"\$dir/src/desktop/target\"
rm -rf -- \"\$dir\"
if [ -e \"\$dir\" ]; then echo \"left: \$dir\"; else echo removed; fi"
    fi
}

claimed=false
licence_transfer=
finish() {
    status=$?
    trap - EXIT
    rm -f "$out/source.tgz"
    if [ -n "$licence_transfer" ]; then rm -rf -- "$licence_transfer"; fi
    if "$claimed"; then
        left=$(remove_trial) || left='left: unknown, ssh failed'
        echo "trial folder: $left"
        [ "$left" = removed ] || status=1
    fi
    exit "$status"
}
trap finish EXIT
trap 'exit 130' HUP INT TERM

git archive --format=tar.gz -o "$out/source.tgz" --prefix= --add-file="$here/remote-package-run.sh" \
    --add-file="$here/remote-package-run.ps1" --prefix=src/ "$sha"

# The trial folder is the claim: a second run finds it and stops.
if [ "$host" = win ]; then
    answer=$(on_host "\$ErrorActionPreference = 'Stop'
\$busy = @(Get-Process cargo, rustc -ErrorAction SilentlyContinue)
if (\$busy.Count) { 'busy: cargo runs there (pid ' + ((\$busy | ForEach-Object { \$_.Id }) -join ' ') + ')'; exit }
\$dir = Join-Path \$HOME '$trial'
if (Test-Path -LiteralPath \$dir) { 'busy: ' + \$dir + ' exists since ' + (Get-Item -LiteralPath \$dir).CreationTime.ToString('s') + '; another run builds, or a killed one left it'; exit }
New-Item -ItemType Directory -Path \$dir | Out-Null
'claimed'")
else
    answer=$(on_host "busy=\$(pgrep -x 'cargo|rustc' | tr '\n' ' ')
if [ -n \"\$busy\" ]; then echo \"busy: cargo runs there (pid \${busy% })\"; exit; fi
dir=\$HOME/$trial
if mkdir -m 700 \"\$dir\" 2>/dev/null; then echo claimed
else echo \"busy: \$dir exists since \$(ls -ld \"\$dir\" | awk '{print \$6, \$7, \$8}'); another run builds, or a killed one left it\"; fi")
fi
if [ "$answer" != claimed ]; then
    echo "${answer:-busy: no answer from $host}" >&2
    exit 2
fi
claimed=true

# -m gives each file the time of this copy. An archive carries the commit's
# time, and cargo would take an older commit for already built.
ssh_to "tar -xzmf - -C $trial" <"$out/source.tgz"
if [ -n "$linux_arch" ]; then
    ssh_to "cat > '$trial/linux-cli-$linux_arch'" <"$linux_cli"
fi
if [ -n "$rust_licenses" ]; then
    # Use tar instead of PowerShell redirection, which can change the encoding.
    licence_transfer=$(mktemp -d "$out/licence-transfer.XXXXXXXX")
    cp "$rust_licenses" "$licence_transfer/rust-licenses.txt"
    tar -cf "$licence_transfer/input.tar" -C "$licence_transfer" rust-licenses.txt
    ssh_to "tar -xf - -C $trial" <"$licence_transfer/input.tar"
fi

echo "building $sha on $host"
start=$(date +%s)
if [ "$host" = win ]; then
    ssh_to "powershell.exe -NoProfile -NonInteractive -ExecutionPolicy Bypass -File $trial\\remote-package-run.ps1"
else
    if [ -n "$linux_arch" ]; then
        ssh_to "bash $trial/remote-package-run.sh '$linux_arch' trial-docker-cli"
    else
        ssh_to "bash $trial/remote-package-run.sh"
    fi
fi </dev/null 2>&1 | sed -u 's/\r$//' | tee "$out/build.log"
if [ "$(tail -n 1 "$out/build.log")" != 'package ready' ]; then
    echo "The build failed. Its log is $out/build.log." >&2
    exit 1
fi
seconds=$(($(date +%s) - start))
ssh_to "tar -cf - -C $trial/package $package" </dev/null | tar -xf - -C "$out"
test -s "$out/$package"
# Cargo names the folder of a crate from this repository, and none for the others.
crates=$(grep '^ *Compiling ' "$out/build.log" | grep -vc '(' || true)
echo "built in ${seconds}s, $crates crates from outside the repository compiled"
sha256sum "$out/$package"
