// Part B of the Mac runs: node cycles.mjs ROOT after [COUNT]. Two local tabs and one remote tab.
// The switch time, the frames of a switch, then COUNT cycles of `press a tab, type`: the text must reach the shown page and no other.
import {existsSync, readFileSync, rmSync} from 'node:fs';
import {setTimeout as delay} from 'node:timers/promises';
import {deep, find, js, keys, median, names, native, note, open, openFar, own_file, p95, post, press, rest, run, seed, shot, step, tab, until} from './lib.mjs';
const total = Number(rest[0] ?? 200);
await run(async () => {
  const [alpha, beta, farDir] = ['Alpha', 'Beta', 'Far'].map(seed);
  await open(alpha, beta); const far = await openFar(farDir), tabs = ['Alpha', 'Beta', far]; await delay(2000);
  note(`row: ${await names()}\n${await native('bounds')}`);
  const show = async name => { await press(tab(name)); await until(name, async () => (await names()).includes(`*${name}`), 5); };
  // The clock of the row's press and of the page's second frame after it got the focus is the same one.
  await step('switch time', async () => {
    for (const name of tabs) { await show(name); await delay(300); await js('front', `window.gotFrame = 0, addEventListener('focus', () => requestAnimationFrame(() => requestAnimationFrame(() => window.gotFrame = performance.timeOrigin + performance.now()))), 1`); }
    await js('row', `addEventListener('mousedown', () => window.pressedAt = performance.timeOrigin + performance.now(), true), 1`);
    const times = [], none = [];
    for (let i = 0; i < 60; i++) {
      const name = tabs[i % 3]; await show(name); await delay(250);
      const [at, frame] = [await js('row', 'pressedAt'), await js('front', 'gotFrame')].map(Number); if (frame > at) times.push(frame - at); else none.push(name);
    }
    return `press to the page's second frame: median ${median(times).toFixed(1)} ms, p95 ${p95(times).toFixed(1)}, max ${Math.max(...times).toFixed(1)}, ${times.length} of 60 counted${none.length ? ', no frame after the press: ' + none.join() : ''}`;
  });
  // A frame that is far from both steady pictures is stale or a mix. Only this app's own window is read.
  await step('stale frames', async () => {
    if (process.env.TRIAL_MAY !== 'true') return 'not measured: no right to read the window';
    post(beta, 'words '.repeat(200)); await show('Beta'); await delay(1500);
    const px = 6600, file = own_file('movie.raw');
    const film = async (seconds, act) => { rmSync(file, {force: true}); const said = await native('watch', String(seconds)); if (said !== 'ok') throw Error(said); await act?.(); await until('the film', () => existsSync(file), seconds + 10); await delay(300); return readFileSync(file); };
    const b = (await film(0.3)).subarray(0, px); await show('Alpha'); await delay(900); const a = (await film(0.3)).subarray(0, px);
    const all = await film(9, async () => { await delay(300); for (let i = 0; i < 20; i++) { await show(i % 2 ? 'Alpha' : 'Beta'); await delay(230); } }), count = all.length / px;
    const off = (x, y) => { let sum = 0; for (let i = 0; i < px; i++) sum += Math.abs(x[i] - y[i]); return sum / px; }, odd = []; let turns = 0, last;
    for (let i = 0; i < count; i++) { const f = all.subarray(i * px, (i + 1) * px), da = off(f, a), db = off(f, b), kind = da < db ? 'a' : 'b'; if (Math.min(da, db) > 1.5) odd.push(`${i}: ${da.toFixed(1)}/${db.toFixed(1)}`); if (last && kind !== last) turns++; last = kind; }
    return `${count} pictures in 9 s, ${turns} of 20 switches seen, the pages differ by ${off(a, b).toFixed(1)}, pictures near neither page: ${odd.length} ${odd.slice(0, 8).join(' ')}`;
  });
  await step('cycles', async () => {
    const letters = 'ABDEFGS', failed = [], times = []; let last = -1;
    for (let i = 0; i < total; i++) {
      // Any other tab than the shown one, so local and remote mix in both directions.
      const next = last < 0 ? 0 : (last + 1 + (i >> 2) % 2) % 3, name = tabs[next]; last = next;
      const strokes = ['Z', letters[i % 7], letters[Math.floor(i / 7) % 7], letters[Math.floor(i / 49)], 'Z'], text = strokes.join('').toLowerCase(), from = Date.now();
      await press(tab(name)); await delay(120); keys('plain', ...strokes);
      let ok = false; for (const end = Date.now() + 3000; !ok && Date.now() < end;) ok = (await js('front', deep)).includes(text);
      const wrong = (await js('hidden', deep)).includes(text), right = (await names()).includes(`*${name}`); times.push(Date.now() - from);
      if (ok && !wrong && right) continue;
      failed.push(i); note(`  cycle ${i} ${name}: arrived ${ok}, also in a hidden page ${wrong}; row ${await names()}; box focused ${await js('front', find('.cb-ime', 'e?.getRootNode().activeElement === e'))}`);
      if (failed.length <= 3) await shot(`cycle-${i}`); if (failed.length > 20) throw Error(`stopped after ${i + 1} cycles with ${failed.length} failures`);
    }
    return `${total - failed.length} of ${total} arrived in the shown page only; failed: ${failed.join() || 'none'}; one cycle ${median(times)} ms`;
  });
});
