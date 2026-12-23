// #3398 part A: node cpu.mjs ROOT before|after. Three projects, the first in front.
// Memory, then CPU for 60 s with 7 samples: all idle, and with a member's answer that streams in a background project.
import {execFileSync} from 'node:child_process';
import {setTimeout as delay} from 'node:timers/promises';
import {NotMeasured, idle, inFront, mine, note, open, pid, post, run, seed, stream, until} from './lib.mjs';
const kinds = ['app', 'page', 'GPU', 'network', 'project'];
const sum = (rows, value) => kinds.map(kind => [kind, rows.filter(row => row.kind === kind).reduce((all, row) => all + value(row), 0)]);
const table = (pairs, digits) => pairs.map(([kind, value]) => `${kind} ${value.toFixed(digits)}`).join(', ') + `, total ${pairs.reduce((all, [, value]) => all + value, 0).toFixed(digits)}`;
// The 10 s before the first counted sample let the start of the state settle, as in #3288.
async function cpu(name) {
  await delay(10000);
  const start = performance.now(), samples = [], words = stream.words; let away = 0;
  for (let i = 0; i <= 60; i++) {
    await delay(Math.max(0, start + i * 1000 - performance.now()));
    if (!inFront()) away++;
    if (i % 10 === 0) samples.push(mine());
    if (away) throw new NotMeasured(`${name}: another app came to the front after ${i} s`);
  }
  if (idle() < 60) throw new NotMeasured(`${name}: a person used the Mac`);
  const first = new Map(samples[0].map(row => [row.id, row.cpu])), used = sum(samples.at(-1), row => row.cpu - (first.get(row.id) ?? 0));
  const all = used.reduce((total, [, value]) => total + value, 0);
  note(`cpu ${name}: ${table(used, 2)} CPU s in 60 s, ${(all / 0.6).toFixed(2)} % of a core; ${samples.length} samples; in front 61/61; words of the stream ${stream.words - words}`);
}
await run(async () => {
  const [alpha, beta, gamma] = ['Alpha', 'Beta', 'Gamma'].map(seed);
  await open(alpha, beta, gamma); await delay(15000);
  const rows = mine(), foot = new Map(execFileSync('/usr/bin/top', ['-l', '1', '-stats', 'pid,mem'], {encoding: 'utf8'}).split('\n').flatMap(line => { const p = /^(\d+)\*?\s+([\d.]+)([BKMG])/.exec(line); return p ? [[+p[1], +p[2] * {B: 1 / 1048576, K: 1 / 1024, M: 1, G: 1024}[p[3]]]] : []; }));
  note(`memory MB, footprint: ${table(sum(rows, row => foot.get(row.id) ?? NaN), 0)}; RSS: ${table(sum(rows, row => row.rss), 0)}; ${rows.length} processes, pages ${rows.filter(row => row.kind === 'page').length}; app ${pid()}`);
  await cpu('all idle');
  stream.on = true; post(beta, '@alice Write the fixture text.');
  const from = stream.words; await until('the stream', () => stream.words > from + 40, 30);
  await cpu('a stream in the background'); stream.on = false;
});
