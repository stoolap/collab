#!/bin/sh
# Export the SDK's synthetic screens and open the local recording inspector.
set -eu
cd "$(dirname "$0")"
repo=$(cd .. && pwd)
. ./deps.sh

corpus=$work/public/corpus
mkdir -p "$corpus"
(cd "$repo"; COLLAB_WEB_SCREENS_DIR="$corpus" cargo nextest run --locked -E 'test(sdk_web_screen_corpus)')
node --input-type=module -e '
  import { readdirSync, writeFileSync } from "node:fs";
  import { join } from "node:path";
  const [dir] = process.argv.slice(1);
  const files = readdirSync(dir).filter(file => file.endsWith(".jsonl")).sort();
  writeFileSync(join(dir, "index.json"), JSON.stringify(files));
' "$corpus"

# The listener must have the launcher's PID. Keep the workspace lease across exec.
if [ -n "$run" ]; then
    exec 7<"$run"
else
    exec 7<&-
fi
exec node --import ./tools/replay-cleanup.mjs node_modules/vite/bin/vite.js --host 127.0.0.1 --open '/framework.html?corpus'
