# Tray keyboard recording

`keys.events` was recorded on Tern 0.9.59 (`121fc3e`). The fixture holds the
program's last frame while the keys run. A `tray.peek` request does not change
the visible peek until a program frame changes it. Keyboard Enter on a selected
finished row sends `tray.open` from the tray, not the row's pointer action.

To record again, from `web/`:

```sh
dir=$(mktemp -d)
fixture="$PWD/fixtures/tray-keyboard"
{
  echo ready
  echo "run \"KINDS_KEYS=1 KINDS_EVENTS=$dir/keys.events node $PWD/fixtures/kinds/play.mjs $fixture/tray.jsonl\""
  echo 'wait 1500'
  while IFS= read -r key; do printf '%s\n' "$key" 'wait 90'; done < "$fixture/keys.txt"
  printf '%s\n' 'wait 800' 'shot tray-keyboard'
} > "$dir/keys.txt"
XDG_CONFIG_HOME="$dir/config" XDG_CACHE_HOME="$dir/cache" \
  XDG_STATE_HOME="$dir/state" XDG_DATA_HOME="$dir/data" \
  tern shot "$dir/keys.txt" --out "$dir" --flat --size 1000x1000 --theme light
cat "$dir/keys.events"
```

Adjacent `k` entries can be grouped into one terminal read.
