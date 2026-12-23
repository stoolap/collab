import { execFile as call } from 'node:child_process';
import { join } from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';
import { promisify } from 'node:util';
import { finish, launch, note, post, root, seed, stream, until } from './fixture.mjs';

const execFile = promisify(call);
const sample = async (...args) => (await execFile('powershell.exe', [
  '-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', join(root, 'cpu.ps1'), ...args.map(String),
], { windowsHide: true, timeout: 90000 })).stdout.trim();
let app;
try {
  const [alpha, beta, gamma] = ['Alpha', 'Beta', 'Gamma'].map(seed);
  app = launch(alpha);
  const shown = (name) => until(`${name} window`, async () => {
    if (app.exitCode !== null) throw Error(`fixture app exited (${app.exitCode})`);
    return (await sample('window', app.pid, name)) === 'True';
  }, 40);
  await shown('Alpha');
  for (const [name, path] of [['Beta', beta], ['Gamma', gamma], ['Alpha', alpha]]) {
    launch(path);
    await shown(name);
    await delay(1000);
  }
  await delay(10000);
  note(await sample('memory', app.pid));
  note(await sample('idle', app.pid));
  stream.on = true;
  post(beta, '@alice Write the fixture text.');
  const start = stream.words;
  await until('the fixture member stream', () => stream.words > start + 40, 30);
  await delay(10000);
  const words = stream.words;
  note(await sample('stream', app.pid));
  note(`Background stream: ${stream.words - words} words during measurement, ${stream.requests} requests`);
} catch (error) {
  note(`NOT MEASURED: ${error.stderr?.trim() || error.message}`);
  process.exitCode = 1;
} finally {
  finish();
  app?.kill();
}
