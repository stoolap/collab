#!/bin/sh
# Run from the repository root on Linux. Needs the Rust MSVC target, Clang,
# and llvm-lib. Check Rust only: there is no Windows SDK or test execution.
# The desktop package is not checked: its Windows Web build needs cmd.exe.
set -eu

if [ "${WINDOWS_CLIPPY_CC:-}" = 1 ]; then
    # Stand in for ring's native objects only. No target linker may use them.
    out='' next=''
    for arg do
        if [ "$next" = output ]; then
            out=$arg
            next=''
        else
            case $arg in
                -E|--version|'-?'|'/?') exec clang --target=x86_64-pc-windows-msvc "$@" ;;
                -Fo*) out=${arg#-Fo} ;;
                -o) next=output ;;
            esac
        fi
    done
    case $out in
        */build/ring-*/out/*|*/build/ring/*/out/*)
            exec clang --target=x86_64-pc-windows-msvc -x c -c /dev/null -o "$out" ;;
        *) printf 'Windows Rust lint cannot compile native output: %s\n' "$out" >&2; exit 1 ;;
    esac
fi

if [ "$(uname -s)" != Linux ] || [ "$#" != 0 ]; then
    printf 'Run tests/windows-clippy.sh without arguments from the repository root on Linux.\n' >&2
    exit 1
fi
command -v clang >/dev/null || { printf 'Windows Rust lint needs clang on PATH.\n' >&2; exit 1; }
AR_x86_64_pc_windows_msvc=$(command -v llvm-lib || command -v llvm-lib-21) || {
    printf 'Windows Rust lint needs llvm-lib on PATH.\n' >&2
    exit 1
}
CC_x86_64_pc_windows_msvc="$(cd "$(dirname "$0")" && pwd)/windows-clippy.sh"
CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER=$(command -v false)
export CC_x86_64_pc_windows_msvc AR_x86_64_pc_windows_msvc CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER
export WINDOWS_CLIPPY_CC=1

exec cargo clippy --locked --target x86_64-pc-windows-msvc --all-targets \
    --target-dir "${CARGO_TARGET_DIR:-target}/windows-clippy" -- -D warnings
