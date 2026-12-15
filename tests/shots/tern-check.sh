#!/bin/sh
# Compare the main scenes' Tern shots with a recorded baseline: see
# tests/shots/TERN-CHECK.md.
command -v python3 >/dev/null || { echo 'tern-check: python3 is required' >&2; exit 2; }
exec python3 -I "$(dirname "$0")/tern-check.py" "$@"
