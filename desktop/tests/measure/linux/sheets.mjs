import { execFileSync } from 'node:child_process';
import { existsSync } from 'node:fs';
import { mkdir, readFile, writeFile } from 'node:fs/promises';
import { join } from 'node:path';

const [root] = process.argv.slice(2);
const web = JSON.parse(await readFile(join(root, 'web-index.json'), 'utf8'));
const manifest = join(root, 'packaged/index.json');
const packaged = existsSync(manifest) ? JSON.parse(await readFile(manifest, 'utf8')) : [];
const rows = [...web, ...packaged];
const themes = ['light', 'dark'];
const widths = [1440, 390];
const areas = new Map();
for (const row of rows) {
  if (!areas.has(row.area)) areas.set(row.area, []);
  areas.get(row.area).push(row);
}
await mkdir(join(root, 'sheets'), { recursive: true });
const lines = ['area\tscene\twidth\theight\ttheme\tcommit\tsource\tpath'];
for (const [area, samples] of [...areas].sort()) {
  samples.sort((a, b) => a.name.localeCompare(b.name) || widths.indexOf(a.width) - widths.indexOf(b.width) || themes.indexOf(a.theme) - themes.indexOf(b.theme));
  const args = [];
  for (const sample of samples) {
    const { name, width, height, theme, commit, source: fixture, path } = sample;
    const file = join(root, path);
    const dimension = execFileSync('magick', ['identify', '-quiet', '-format', '%wx%h', file], { encoding: 'utf8' }).trim();
    if (dimension !== `${width}x${height}`) throw Error(`${path}: ${dimension}, expected ${width}x${height}`);
    args.push('-label', `${name}\n${dimension} · ${theme}`, file);
    lines.push([area, name, width, height, theme, commit, fixture, path].join('\t'));
  }
  execFileSync('magick', ['montage', '-font', 'DejaVu-Sans', '-pointsize', '14', '-background', '#eee', '-fill', '#111',
    ...args, '-thumbnail', '350x340', '-geometry', '350x340+5+6', '-tile', '4x', '-quality', '84', join(root, 'sheets', `${area}.jpg`)]);
}
await writeFile(join(root, 'index.tsv'), `${lines.join('\n')}\n`);
console.log(`${rows.length} PNGs, ${new Set(rows.map(row => `${row.area}/${row.name}`)).size} scenes, ${areas.size} sheets`);
