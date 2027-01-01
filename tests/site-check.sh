#!/bin/sh
# Build both Pages paths and the fallback. Check links, the sample and Chromium.
# With an output directory, export the checked root build to that new directory.
set -eu
if [ "$#" -gt 1 ] || { [ "$#" -eq 1 ] && [ -z "$1" ]; }; then
    echo 'Usage: tests/site-check.sh [new-output-directory]' >&2
    exit 2
fi
output=${1:-}
case "$output" in
    ''|/*) ;;
    *) output=$PWD/$output ;;
esac
cd "$(dirname "$0")/.."
repo=$PWD
trial=$(mktemp -d /tmp/collab-site.XXXXXXXX)
trap 'rm -rf "$trial"' EXIT
export COLLAB_SITE_RECORDINGS="$trial"
export BUNDLE_GEMFILE="$repo/docs/Gemfile" BUNDLE_FROZEN=true
export BUNDLE_PATH="${BUNDLE_PATH:-$trial/gems}"
bundle check >/dev/null || bundle install --jobs 6
cargo nextest run --locked -E 'test(sdk_site_replay_fixture) or test(site_help_topics)'
cp -R docs "$trial/source"
cp install.sh install.ps1 "$trial/source/"
(
    cd web
    . ./deps.sh
    if [ "${COLLAB_SITE_INSTALL_CHROMIUM:-}" = 1 ]; then
        node node_modules/playwright-core/cli.js install --with-deps --only-shell chromium
    fi
    node node_modules/vite/bin/vite.js build --config vite.site.config.ts --outDir "$trial/replay"
    cp -R "$trial/replay/icons/." "$trial/source/"
    bundle exec jekyll build --disable-disk-cache -s "$trial/source" -d "$trial/static"
    node tools/stage-site.mjs "$trial/replay" "$trial/source"
    bundle exec jekyll build --disable-disk-cache -s "$trial/source" -d "$trial/root"
    bundle exec jekyll build --disable-disk-cache -s "$trial/source" -d "$trial/sub" --baseurl /collab
    COLLAB_SITE_REPLAY_WEBKIT=0 node tools/site-replay-check.mjs "$trial/root" "${COLLAB_SITE_SHOTS:-}"
    if [ "${COLLAB_SITE_REPLAY_WEBKIT:-}" = 1 ]; then
        node tools/site-replay-check.mjs "$trial/root" "${COLLAB_SITE_SHOTS:-}"
    fi
    node tools/site-home-check.mjs "$repo" "$trial" "${COLLAB_SITE_SHOTS:-}"
    node tools/site-search-check.mjs "$trial" "${COLLAB_SITE_SHOTS:-}"
)
if [ -n "$output" ]; then
    mkdir -- "$output"
    cp -R "$trial/root/." "$output/"
fi
