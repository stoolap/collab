# Source in a local measurement wrapper. Keep evidence outside the trial directory.
measure_local_trial() {
    trial=$(mktemp -d "${TMPDIR:-/tmp}/collab-measure.XXXXXXXX")
    trap 'rm -rf -- "$trial"' EXIT
    trap 'exit 1' HUP INT TERM
}
