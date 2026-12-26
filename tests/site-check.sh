#!/bin/sh
# Build both Pages paths and the fallback. Check links, the sample and Chromium.
set -eu
cd "$(dirname "$0")/.."
repo=$PWD
trial=$(mktemp -d /tmp/collab-site.XXXXXXXX)
trap 'rm -rf "$trial"' EXIT
export COLLAB_SITE_RECORDINGS="$trial"
export BUNDLE_GEMFILE="$repo/docs/Gemfile" BUNDLE_FROZEN=true
export BUNDLE_PATH="${BUNDLE_PATH:-$trial/gems}"
bundle check >/dev/null || bundle install --jobs 6
cargo nextest run --locked -E 'test(sdk_site_replay_fixture)'
cp -R docs "$trial/source"
bundle exec jekyll build --disable-disk-cache -s "$trial/source" -d "$trial/static"
(
    cd web
    . ./deps.sh
    node node_modules/vite/bin/vite.js build --config vite.site.config.ts --outDir "$trial/replay"
    node tools/site-replay-check.mjs "$trial/replay"
    node tools/stage-site.mjs "$trial/replay" "$trial/source"
    bundle exec jekyll build --disable-disk-cache -s "$trial/source" -d "$trial/root"
    bundle exec jekyll build --disable-disk-cache -s "$trial/source" -d "$trial/sub" --baseurl /collab
    node tools/site-home-check.mjs "$repo" "$trial" "${COLLAB_SITE_SHOTS:-}"
)
