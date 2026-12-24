// Shared parts of the Mac runs. ROOT holds Collab.app, drive.dylib and keys. The app is the product, unchanged.
// `tabs` is false for the package from before the tab window (dd2d0749f): one window per project.
import {execFileSync, spawn, spawnSync} from 'node:child_process';
import {appendFileSync, existsSync, mkdirSync, openSync, readFileSync, realpathSync, renameSync, writeFileSync} from 'node:fs';
import {createServer} from 'node:http';
import {join} from 'node:path';
import {setTimeout as delay} from 'node:timers/promises';
export const [root, mode, ...rest] = process.argv.slice(2), tabs = mode !== 'before', out = join(root, 'evidence');
const contents = join(root, 'Collab.app/Contents'), app = join(contents, 'MacOS/collab-desktop'), library = join(root, 'drive.dylib');
const [home, data, own] = ['home', 'data', 'native'].map(name => join(root, name));
for (const dir of [home, data, own, out]) mkdirSync(dir, {recursive: true, mode: 0o700});
if (!existsSync(library)) throw Error('no library');
export const note = line => { console.log(line); appendFileSync(join(out, 'result.txt'), line + '\n'); };
/** The run gives no result now, for a reason outside the app. The wait script tries again. */
export class NotMeasured extends Error {}

// A Responses service on this machine only. While `stream.on`, an answer goes on, one word each 50 ms.
export const stream = {on: false, words: 0, requests: 0};
const say = event => `data: ${JSON.stringify(event)}\n\n`;
const fake = createServer((request, response) => {
  request.resume().on('end', async () => {
    stream.requests++;
    response.writeHead(200, {'content-type': 'text/event-stream'});
    let text = '';
    do {
      const delta = stream.words % 15 === 14 ? 'fixture.\n\n' : 'words ';
      text += delta; stream.words++;
      response.write(say({type: 'response.output_text.delta', delta}));
      await delay(50);
    } while (stream.on && !response.destroyed);
    response.write(say({type: 'response.output_item.done', item: {type: 'message', role: 'assistant', content: [{type: 'output_text', text}]}}));
    response.end(say({type: 'response.completed', response: {usage: {input_tokens: 100, input_tokens_details: {cached_tokens: 0}, output_tokens: 10, output_tokens_details: {reasoning_tokens: 0}}}}));
  });
}).listen(0, '127.0.0.1');
await new Promise(done => fake.once('listening', done));

writeFileSync(join(root, 'gitconfig'), '[user]\nname = Fixture\nemail = fixture@example.invalid\n');
export const env = {...process.env, HOME: home, USER: 'fixture', LOGNAME: 'fixture', COLLAB_HOME: data, XDG_RUNTIME_DIR: own, ANTHROPIC_API_KEY: 'fixture-not-a-credential', ANTHROPIC_BASE_URL: 'http://127.0.0.1:1', COLLAB_OPENAI_URL: `http://127.0.0.1:${fake.address().port}/v1`, COLLAB_OPENAI_TOKEN: 'fake',
  COLLAB_NO_UPDATE: '1', RUST_BACKTRACE: 'full', GIT_CONFIG_NOSYSTEM: '1', GIT_CONFIG_GLOBAL: join(root, 'gitconfig')};
for (const name of execFileSync('git', ['rev-parse', '--local-env-vars'], {encoding: 'utf8'}).trim().split('\n')) delete env[name];
for (const name of ['COLLAB_MEMBER', 'COLLAB_SOCK', 'OPENAI_API_KEY', 'ANTHROPIC_AUTH_TOKEN', 'SSH_AUTH_SOCK']) delete env[name];
export function seed(project) {
  const dir = join(root, project); mkdirSync(dir);
  for (const args of [['init', '-q', '--template='], ['commit', '--allow-empty', '-qm', 'Start']]) execFileSync('git', ['-C', dir, ...args], {env});
  let hash = 0xcbf29ce484222325n;
  for (const byte of Buffer.from(realpathSync.native(dir))) hash = BigInt.asUintN(64, (hash ^ BigInt(byte)) * 0x100000001b3n);
  const group = join(data, project, (hash >> 32n).toString(16).padStart(8, '0'));
  mkdirSync(group, {recursive: true, mode: 0o700}); writeFileSync(join(group, 'members'), 'alice'); writeFileSync(join(group, 'models'), 'alice openai/gpt-6.2-sol -\n');
  return dir;
}
/** A message to the group, from the command line of the package. */
export const post = (dir, text) => execFileSync(join(contents, 'MacOS/collab'), ['say', text], {cwd: dir, env, stdio: 'ignore'});

let child, ended, stopped, m = 0;
export const pid = () => child.pid;
export const until = async (what, probe, seconds = 20) => { for (const end = Date.now() + seconds * 1000; Date.now() < end; await delay(50)) { if (stopped) throw stopped; if (ended !== undefined) throw Error(`the app ended (${ended}) before: ${what}`); const value = await probe(); if (value) return value; } throw Error(`not reached: ${what}`); };
export const native = async (op, text = '') => { if (stopped) throw stopped; if (op === 'click') checkActivity(true); const i = ++m; writeFileSync(join(own, 'tmp'), `${op}|${text}`); renameSync(join(own, 'tmp'), join(own, `in-${i}`)); await until(op, () => existsSync(join(own, `out-${i}`))); const result = readFileSync(join(own, `out-${i}`), 'utf8'); if (result === 'not front') throw new NotMeasured('another app is in front'); return result; };
export const js = (page, code) => native(`js-${page}`, code);
export const deep = `(() => { const all = r => [...r.querySelectorAll('*')].filter(e => e.shadowRoot).map(e => all(e.shadowRoot)).join(' ') + ' ' + ((r.body ?? r).innerText ?? [...r.children].map(c => c.innerText ?? '').join(' ')); return all(document) })()`;
export const find = (selector, use = '!!e') => `(() => { const go = r => r.querySelector(${JSON.stringify(selector)}) ?? [...r.querySelectorAll('*')].reduce((f, e) => f ?? (e.shadowRoot ? go(e.shadowRoot) : null), null); const e = go(document); return ${use} })()`;
export const names = () => js('row', `[...document.querySelectorAll('.tab')].map(t => (t.hasAttribute('data-front') ? '*' : '') + t.querySelector('.tab-name').textContent).join('|')`);
export const tab = name => `[...document.querySelectorAll('.tab')].find(t => t.querySelector('.tab-name').textContent === ${JSON.stringify(name)}).querySelector('[role=tab]')`;
const middle = selector => js('row', `(r => (r.x + r.width / 2) + ',' + (r.y + r.height / 2))((${selector}).getBoundingClientRect())`);
export const press = async selector => native('click', await middle(selector));
export const shot = async name => { if (process.env.TRIAL_MAY !== 'true') throw new NotMeasured('screen capture permission is not available'); await delay(500); checkActivity(true); execFileSync('/usr/sbin/screencapture', ['-x', '-o', '-l', await native('id'), join(out, `${name}.png`)]); };
export const step = async (name, run) => { try { note(`${name}: ${await run()}`); } catch (error) { if (error instanceof NotMeasured) throw error; note(`${name}: FAILED: ${error.message}`); await shot('failed-' + name.replace(/\W+/g, '-')).catch(() => {}); } };
export const median = list => [...list].sort((a, b) => a - b)[list.length >> 1];
export const p95 = list => [...list].sort((a, b) => a - b)[Math.ceil(list.length * 0.95) - 1];

// Keys go only to this app's process, and only while it is in front: the machine can be in use.
const helper = (...args) => spawnSync(join(root, 'keys'), args.map(String), {encoding: 'utf8'});
export const inFront = () => helper(pid(), 'front').status === 0;
export const keys = (chord, ...strokes) => { checkActivity(true); const ran = helper(pid(), chord, ...strokes); if (ran.status === 3) throw new NotMeasured('user input or another app in front'); if (ran.status) throw Error(`keys ${ran.status}`); };
/** Seconds since the last key, click or turn of the wheel on this Mac. */
export const idle = () => Number(helper(1, 'idle').stdout);
let watchFront = false;
function checkActivity(front = watchFront) {
  if (stopped) throw stopped;
  if (helper(1, 'idle').status) throw new NotMeasured('user input during the run');
  if (front && !inFront()) throw new NotMeasured('another app is in front');
}

export function openProject(dir) {
  checkActivity(true);
  execFileSync(app, [dir], {env, timeout: 15000});
}

/** Start the app with these projects. The first one is in front at the end. */
export async function open(...dirs) {
  const free = helper(1, 'idle'), screen = helper(1, 'screen'); note(`${mode}: idle ${free.stdout.trim()} s; ${screen.stdout.trim()}`);
  if (free.status || screen.status) throw new NotMeasured('a person uses the Mac, or its screen is locked');
  child = spawn(app, dirs.slice(0, 1), {env: {...env, DYLD_INSERT_LIBRARIES: library, TRIAL_NATIVE: own}, stdio: ['ignore', 'ignore', openSync(join(out, 'app.err'), 'a')]});
  child.on('exit', (code, signal) => ended = signal ?? code);
  await until('the trial window', () => native('front').then(text => text === 'ok'), 40);
  checkActivity(false);
  if (helper(1, 'screen').status) throw new NotMeasured('the Mac screen is locked');
  if (!inFront()) await native('key');
  await until('the trial in front', inFront, 5);
  watchFront = true;
  for (const [i, dir] of dirs.entries()) {
    const name = dir.split('/').at(-1);
    if (i) openProject(dir);
    if (!tabs) await native('window', name);
    await until(`the window of ${name}`, () => native('front').then(text => text === 'ok'), 40);
    if (!tabs) await until(`${name} key window`, () => native('ready').then(text => text === 'ok'));
    if (tabs) await until(`the tab of ${name}`, async () => (await names()).includes(`*${name}`), 30);
    await until(`the page of ${name}`, () => js('front', find('.cb-ime')).then(value => value === '1'), 30);
  }
  if (dirs.length > 1) openProject(dirs[0]);
  if (!tabs) {
    await native('window', dirs[0].split('/').at(-1));
    await until('the first key window', () => native('ready').then(text => text === 'ok'));
  }
  await delay(500);
  if (!inFront()) throw new NotMeasured('Collab did not come to the front');
}

/** A group that this Mac serves on its own loopback. Its page opens as a remote tab, and gets the pairing code. */
let server;
export async function openFar(dir) {
  let told = ''; server = spawn(join(root, 'far-collab'), ['web', 'serve', dir], {cwd: dir, env, stdio: ['pipe', 'pipe', 'inherit']}); server.stdout.on('data', chunk => told += chunk);
  const url = await until('the server', () => told.match(/http:\/\/127\.0\.0\.1:\d+/)?.[0], 30);
  const code = await until('the code', () => told.match(/Pairing code:\s*(\d{3})\s*(\d{3})/), 30);
  await press(`document.getElementById('new-tab')`); await until('the list', async () => (await names()).includes('*Projects'));
  await until('the address button', () => js('front', `!!document.getElementById('open-address')`).then(value => value === '1'));
  await js('front', `document.getElementById('open-address').click(), document.getElementById('address-field').value = '${url}', document.getElementById('address-open').click(), 1`);
  await until('the pairing form', () => js('front', `!!document.querySelector('#pair:not([hidden]) #code')`).then(value => value === '1'), 30);
  await js('front', `document.getElementById('code').value ='${code[1]}${code[2]}', document.getElementById('pair').requestSubmit(), 1`);
  await until('the remote page', () => js('front', find('.cb-ime')).then(value => value === '1'), 30);
  return (await names()).split('|').find(name => name.startsWith('*')).slice(1);
}
export const own_file = name => join(own, name);

const seconds = text => text.split(':').reduce((sum, part) => sum * 60 + Number(part), 0);
const processes = () => execFileSync('/bin/ps', ['-axww', '-o', 'pid=,ppid=,uid=,rss=,time=,comm='], {encoding: 'utf8'}).split('\n').flatMap(line => {
  const p = /^\s*(\d+)\s+(\d+)\s+(\d+)\s+(\d+)\s+([\d:.]+)\s+(.+)$/.exec(line);
  return p ? [{id: +p[1], parent: +p[2], uid: +p[3], rss: +p[4] / 1024, cpu: seconds(p[5]), path: p[6]}] : [];
});
// launchd starts the pages' processes: those that ran before belong to other apps.
const earlier = new Set(processes().map(p => p.id));
/** The app's processes, by kind: app, page, GPU, network and project. */
export function mine() {
  const all = processes(), ids = new Set([pid()]);
  for (let size; size !== ids.size;) { size = ids.size; for (const p of all) if (ids.has(p.parent)) ids.add(p.id); }
  return all.filter(p => ids.has(p.id) || p.uid === process.getuid() && !earlier.has(p.id) && /com\.apple\.WebKit\./.test(p.path))
    .map(p => ({...p, kind: p.id === pid() ? 'app' : /WebContent/.test(p.path) ? 'page' : /WebKit\.GPU/.test(p.path) ? 'GPU' : /WebKit/.test(p.path) ? 'network' : 'project'}));
}
export async function close() { if (child && ended === undefined) { child.kill(); await delay(3000); if (ended === undefined) child.kill('SIGKILL'); } server?.kill(); fake.closeAllConnections(); fake.close(); }
/** Run the part, then end the app. Exit code 5: not measured now. */
export async function run(part) {
  for (const signal of ['SIGHUP', 'SIGINT', 'SIGTERM']) process.once(signal, async () => { await close(); process.exit(1); });
  let code = 0, timer;
  const activity = new Promise((_, reject) => {
    timer = setInterval(() => {
      try { checkActivity(); } catch (error) { stopped = error; reject(error); }
    }, 500);
  });
  try {
    checkActivity();
    await Promise.race([activity, part()]);
    checkActivity();
    note(`${mode}: end of the run`);
  } catch (error) {
    code = error instanceof NotMeasured ? 5 : 1;
    note(`${code === 5 ? 'NOT MEASURED' : 'FAILED'}: ${error.message}`);
    if (code === 1) await shot('failed').catch(() => {});
  } finally { clearInterval(timer); }
  await close(); process.exit(code);
}
