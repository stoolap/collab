import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { createReadStream, existsSync } from 'node:fs';
import { mkdir, readFile, writeFile } from 'node:fs/promises';
import { join } from 'node:path';

const [root] = process.argv.slice(2);
const read = async path => JSON.parse(await readFile(path, 'utf8'));
const { inventory, commit } = await read(join(root, 'inventory.json'));
const areas = Object.groupBy(inventory, row => row.area);
const themes = ['light', 'dark'];
const states = ['rest', 'hover', 'focus'];
const data = new Map(inventory.map(row => [row.id, { ...row, measurements: {} }]));
let files = 0;
for (const theme of themes) for (const dir of ['captures', 'recovery']) {
  const file = join(root, dir, `measure-${theme}.json`);
  if (dir === 'recovery' && !existsSync(file)) continue;
  const { commit: recorded, measurements } = await read(file);
  assert.equal(recorded, commit);
  assert.equal(measurements.length, new Set(measurements.map(row => row.n)).size);
  if (dir === 'captures') assert.equal(measurements.length, inventory.length);
  for (const row of measurements) {
    for (const file of Object.values(row.files ?? {})) {
      const bytes = createReadStream(join(root, dir, file), { start: 0, end: 7 });
      for await (const header of bytes) assert.equal(header.toString('hex'), '89504e470d0a1a0a', file);
      files++;
    }
    const target = data.get(row.n);
    assert.equal(row.style, target.style);
    if (dir === 'captures' || !row.error && !row.hoverGap) target.measurements[theme] = { ...row, dir };
  }
}

function magick(args) {
  const proc = spawnSync('magick', args, { stdio: ['ignore', 'inherit', 'inherit'] });
  if (proc.error) throw proc.error;
  assert.equal(proc.status, 0);
}
const sheets = join(root, 'sheets');
await mkdir(sheets, { recursive: true });
const blank = join(sheets, 'not-captured.png');
magick(['-size', '216x72', 'xc:#e6ebf0', '-fill', '#454f59', '-font', 'DejaVu-Sans', '-pointsize', '14', '-gravity', 'center',
  '-annotate', '0', 'Not captured', blank]);
const index = [];
const counts = {};
const gaps = [];
for (const [area, terms] of Object.entries(areas)) {
  const montage = ['montage', '-font', 'DejaVu-Sans', '-pointsize', '12', '-background', '#e2e8ef', '-fill', '#17212c', '-geometry', '234x74+5+5', '-tile', '6x'];
  const group = { styles: terms.length, automaticFlags: 0, incomplete: 0, noFlagOrGap: 0 };
  for (const item of terms) {
    const row = data.get(item.id);
    let flagged = false, incomplete = false;
    for (const theme of themes) {
      const r = row.measurements[theme];
      const gap = r.error || r.hoverGap || (r.focus && (!r.focus.focusVisible || r.focus.paints[0].opacity === '0') ? 'visible focus not confirmed' : '')
        || (r.rest?.paints[0].opacity === '0' && r.hover?.paints[0].opacity === '0' ? 'control invisible at rest and hover' : '');
      incomplete ||= !!gap;
      flagged ||= !!r.issue?.length && !gap;
      if (gap) gaps.push([area, item.id, theme, r.name, gap].join('\t'));
      for (const state of states) {
        const file = r.files?.[state] ? `${r.dir}/${r.files[state]}` : null;
        index.push([area, item.id, theme, state, r.name.replaceAll(/\s+/g, ' '), file ?? r.focusGap ?? gap ?? 'not captured'].join('\t'));
        montage.push('-label', `#${item.id} ${theme} ${state}`, file ? join(root, file) : blank);
      }
    }
    if (incomplete) group.incomplete++;
    else if (flagged) group.automaticFlags++;
    else group.noFlagOrGap++;
  }
  magick([...montage, join(sheets, `${area}.png`)]);
  counts[area] = group;
  console.log(`${area}: ${terms.length} styles, ${group.noFlagOrGap} without automatic flag or gap`);
}

await writeFile(join(root, 'INDEX.tsv'), `alan\tstil\ttema\tdurum\tetiket\tdosya veya neden\n${index.join('\n')}\n`);
await writeFile(join(root, 'GAPS.tsv'), `alan\tstil\ttema\tetiket\tneden\n${gaps.join('\n')}\n`);
await writeFile(join(root, 'COUNTS.json'), JSON.stringify({ commit, validPngFiles: files, counts }, null, 2));
