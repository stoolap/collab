import { execFileSync, spawn } from 'node:child_process';
import { appendFileSync, closeSync, mkdirSync, openSync, realpathSync, writeFileSync } from 'node:fs';
import { createServer } from 'node:http';
import { join } from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';

export const [root, variant, phase] = process.argv.slice(2);
export const out = join(root, 'evidence');
const app = join(root, 'app', 'collab-desktop.exe');
export const cli = join(root, 'app', 'bin', 'collab.exe');
const [home, data, appData, localData] = ['home', 'data', 'app-data', 'local-data'].map(name => join(root, name));
for (const dir of [home, data, appData, localData, out]) mkdirSync(dir, { recursive: true });
export const note = (line) => {
  console.log(line);
  appendFileSync(join(out, 'result.txt'), `${line}\n`);
};

export const stream = { on: false, words: 0, requests: 0 };
const event = (value) => `data: ${JSON.stringify(value)}\n\n`;
const fake = createServer((request, response) => {
  request.resume().on('end', async () => {
    stream.requests++;
    response.writeHead(200, { 'content-type': 'text/event-stream' });
    let text = '';
    do {
      const delta = stream.words % 15 === 14 ? 'fixture.\n\n' : 'words ';
      text += delta;
      stream.words++;
      response.write(event({ type: 'response.output_text.delta', delta }));
      await delay(50);
    } while (stream.on && !response.destroyed);
    response.write(event({ type: 'response.output_item.done', item: { type: 'message', role: 'assistant', content: [{ type: 'output_text', text }] } }));
    response.end(event({ type: 'response.completed', response: { usage: { input_tokens: 100, input_tokens_details: { cached_tokens: 0 }, output_tokens: 10, output_tokens_details: { reasoning_tokens: 0 } } } }));
  });
}).listen(0, '127.0.0.1');
await new Promise(done => fake.once('listening', done));

const gitconfig = join(root, 'gitconfig');
writeFileSync(gitconfig, '[user]\nname = Fixture\nemail = fixture@example.invalid\n');
// In particular, git -C does not override inherited GIT_DIR or GIT_WORK_TREE.
const inherited = /^(?:GIT_|COLLAB_|OPENAI_|ANTHROPIC_|CLAUDE_|CODEX_|WEBVIEW2_|SSH_|(?:HTTP|HTTPS|ALL)_PROXY$)/i;
export const env = {
  ...Object.fromEntries(Object.entries(process.env).filter(([name]) => !inherited.test(name))),
  HOME: home, USERPROFILE: home, APPDATA: appData, LOCALAPPDATA: localData, COLLAB_HOME: data,
  WEBVIEW2_USER_DATA_FOLDER: join(root, 'webview'), GIT_CONFIG_GLOBAL: gitconfig, GIT_CONFIG_NOSYSTEM: '1', GIT_TERMINAL_PROMPT: '0', COLLAB_NO_UPDATE: '1',
  ANTHROPIC_API_KEY: 'fixture-not-a-credential', ANTHROPIC_BASE_URL: 'http://127.0.0.1:1',
  COLLAB_OPENAI_URL: `http://127.0.0.1:${fake.address().port}/v1`, COLLAB_OPENAI_TOKEN: 'fake',
};

export function seed(name) {
  const dir = join(root, name);
  mkdirSync(dir, { recursive: true });
  for (const args of [['init', '-q'], ['commit', '--allow-empty', '-qm', 'Start']]) execFileSync('git', ['-C', dir, ...args], { env });
  let hash = 0xcbf29ce484222325n;
  for (const byte of Buffer.from(realpathSync.native(dir))) hash = BigInt.asUintN(64, (hash ^ BigInt(byte)) * 0x100000001b3n);
  const group = join(data, name, (hash >> 32n).toString(16).padStart(8, '0'));
  mkdirSync(group, { recursive: true });
  writeFileSync(join(group, 'members'), 'alice');
  writeFileSync(join(group, 'models'), 'alice openai/gpt-6.2 -\n');
  return dir;
}

export function launch(...args) {
  const err = openSync(join(out, 'app.err'), 'a');
  try { return spawn(app, args, { env, stdio: ['ignore', 'ignore', err] }); }
  finally { closeSync(err); }
}

export const post = (dir, text) => execFileSync(cli, ['say', text], { cwd: dir, env, timeout: 15000, windowsHide: true });

export async function until(what, probe, seconds = 20) {
  for (const end = Date.now() + seconds * 1000; Date.now() < end; await delay(80)) {
    const value = await probe();
    if (value) return value;
  }
  throw Error(`not reached: ${what}`);
}

export function finish() {
  stream.on = false;
  fake.closeAllConnections();
  fake.close();
}
