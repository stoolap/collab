import { execFileSync, spawn } from 'node:child_process';
import { writeFileSync } from 'node:fs';
import { createServer } from 'node:http';
import { join } from 'node:path';
import { createInterface } from 'node:readline';
import { setTimeout as delay } from 'node:timers/promises';
import { cli, env, finish, launch, note, out, phase, root, seed, until } from './fixture.mjs';

let remoteText = '';
const remote = createServer((request, response) => {
  if (request.method === 'POST' && request.url === '/draft') {
    let text = '';
    request.on('data', part => text += part);
    request.on('end', () => { remoteText = text; response.writeHead(204).end(); });
    return;
  }
  response.setHeader('content-type', 'text/html');
  response.end(`<!doctype html><meta charset=utf-8><title>collab</title><label>Remote fixture <textarea autofocus></textarea></label>
<script>const field=document.querySelector('textarea');let sent=Promise.resolve();field.addEventListener('input',()=>{const text=field.value;sent=sent.then(()=>fetch('/draft',{method:'POST',body:text}));});</script>`);
}).listen(0, '127.0.0.1');

let child, helper;
try {
  await new Promise(done => remote.once('listening', done));
  const far = `127.0.0.1:${remote.address().port}`;
  writeFileSync(join(env.COLLAB_HOME, 'desktop-addresses.json'), JSON.stringify([{ address: `http://${far}`, last_opened: 1 }]));
  child = launch();
  helper = spawn('powershell.exe', ['-NoProfile', '-STA', '-ExecutionPolicy', 'Bypass', '-File', join(root, 'window.ps1'), String(child.pid)], {
    stdio: ['pipe', 'pipe', 'inherit'], windowsHide: true,
  });
  const lines = [];
  createInterface({ input: helper.stdout }).on('line', line => lines.push(line));
  async function hand(line) {
    const from = lines.length;
    helper.stdin.write(`${line}\n`);
    const { reply } = await until(`window helper ${line.split(' ')[0]}`, () => {
      if (helper.exitCode !== null) throw Error(`window helper exited (${helper.exitCode})`);
      return lines.length > from && { reply: lines[from] };
    }, 18);
    if (reply.startsWith('error ')) throw Error(reply.slice(6));
    return reply;
  }
  const windows = async () => (await hand('windows')).split(' | ');
  async function front(name) {
    const title = (await windows()).find(title => title.startsWith(name));
    return title && await hand(`front ${title}`) === 'foreground:True';
  }
  const element = (kind, name) => until(`${kind} ${name}`, async () => {
    const point = await hand(`element ${kind} ${name}`);
    return point === 'absent' ? false : point;
  }, 12);
  const click = async (kind, name) => hand(`click ${await element(kind, name)}`);
  const shot = (name) => hand(`shot ${join(out, `${name}.png`)}`);
  const read = (cwd) => execFileSync(cli, ['read', '-n', '40'], { cwd, env, encoding: 'utf8', windowsHide: true, timeout: 10000 });
  const cold = phase === 'cold' || phase === 'cold-settled';

  const start = await until('startup window', async () => (await windows()).find(name => /^(Collab|Projects)/.test(name)), 40);
  if (!await front(start)) throw Error('The startup window is not in front');
  if (phase === 'shot') await shot('projects');
  await click('button', far);
  await until('address in front', () => front(far), 20);
  if (!cold) await element('edit', 'Remote fixture');
  const names = ['Alpha', 'Beta', far], dirs = [];
  for (const name of names.slice(0, 2)) {
    const dir = seed(name);
    dirs.push(dir);
    const at = performance.now();
    launch(dir);
    await until(`${name} title in front`, () => front(name), 20);
    if (!cold) {
      await element('edit', 'Message');
      note(`${name} first accessible composer: ${(performance.now() - at).toFixed(1)} ms after launch request`);
    }
  }
  const positions = [];
  for (const name of names) positions.push(await element('tab', name));
  async function select(index) {
    await hand(`click ${positions[index]}`);
    if (!await front(names[index])) throw Error(`${names[index]} is not the selected tab`);
  }
  if (phase === 'shot') {
    await select(0);
    await element('edit', 'Message');
    await shot('project');
  } else {
    const order = cold ? [0, 1, 0, 2] : Array.from({ length: 200 }, (_, i) => i % names.length);
    const markers = order.map((_, i) => `q${String(i).padStart(3, '0')}z`);
    const expected = names.map(() => ''), releaseToTypeMs = [];
    if (phase === 'cold-settled') await delay(6000);
    for (const [i, index] of order.entries()) {
      const token = markers[i];
      releaseToTypeMs.push(Number(await hand(`mark ${positions[index]} ${names[index]} ${token}`)));
      expected[index] += token;
    }
    const observed = ['', ''];
    for (let i = 0; i < dirs.length; i++) {
      const old = read(dirs[i]);
      await select(i);
      await element('edit', 'Message');
      await hand(`send ${names[i]}`);
      const raw = await until('local draft sent', () => {
        const now = read(dirs[i]);
        return now !== old && now;
      }, 9).catch(() => old);
      observed[i] = raw.split(/\r?\n/).filter(line => /^#\d+ .* \[say\] /.test(line)).at(-1)?.replace(/^#\d+ .*? \[say\] /, '') ?? '';
    }
    // The offscreen address sends its input events as ordered POSTs.
    observed[2] = await until('final address draft', () => remoteText === expected[2] && remoteText, 3).catch(() => remoteText);
    const alphaReturns = cold ? [0, 2].map(i => ({
      marker: markers[i], complete: observed[0].includes(markers[i]), releaseToTypeMs: releaseToTypeMs[i],
    })) : undefined;
    writeFileSync(join(out, 'drafts.json'), JSON.stringify({ expected, observed, releaseToTypeMs, alphaReturns }, null, 2));
    if (alphaReturns) note(`Complete Alpha markers: first return ${alphaReturns[0].complete}, second return ${alphaReturns[1].complete}`);
    const equal = expected.map((value, i) => value === observed[i]);
    note(`${order.length} real tab presses; whole draft equality ${equal.join('/')}. See drafts.json. No paint timing.`);
    if (!equal.every(Boolean)) process.exitCode = 2;
  }
} catch (error) {
  note(`NOT MEASURED: ${error.message}`);
  process.exitCode = 1;
} finally {
  helper?.stdin.end();
  helper?.kill();
  child?.kill();
  remote.closeAllConnections();
  remote.close();
  finish();
}
