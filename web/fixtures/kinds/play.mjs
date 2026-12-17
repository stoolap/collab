#!/usr/bin/env node
// Plays a TSP recording to the terminal it runs in, as the program that
// recorded it would: each "out" line goes out as one APC string at its `t`
// (ms from start). "in" lines are what the terminal answered; they are not
// sent. It knows no app: any recording in the web's JSONL format plays.
// It stays until it is stopped, so the terminal keeps the surface open.
import { appendFileSync, readFileSync } from 'node:fs';

const path = process.argv[2];
if (!path) {
  process.stderr.write('usage: play.mjs RECORDING.jsonl\n');
  process.exit(2);
}
const lines = readFileSync(path, 'utf8').split('\n').filter((line) => line.trim());
const out = lines.map((line) => JSON.parse(line)).filter((m) => m.dir === 'out');

// The terminal's replies arrive on stdin: raw mode keeps them from echoing.
// With KINDS_ERRORS set, each `error` event Tern sends (a malformed body, an
// unknown kind) is appended to that file as one JSON line. With KINDS_EVENTS
// set, each user event (a click's `action`, `select`, …) is appended to that
// file the same way; the terminal's own reports (`ack`, `resize`, …) are not.
// With KINDS_KEYS set, it asks for kitty keys (flag 1) and bracketed paste, as
// the TSP SDK does, and appends the key bytes between events as {"k": bytes}.
const reports = new Set(['ack', 'resize', 'theme', 'motion', 'features', 'visible', 'checkout', 'gone', 'error']);
const keys = process.env.KINDS_KEYS && process.env.KINDS_EVENTS;
if (process.stdin.isTTY) process.stdin.setRawMode(true);
if (keys) process.stdout.write('\x1b[>1u\x1b[?2004h');
process.stdin.resume();
let input = '';
process.stdin.on('data', (chunk) => {
  input += chunk.toString('utf8');
  for (;;) {
    const at = input.indexOf('\x1b_tsp;');
    const bytes = at < 0 ? input : input.slice(0, at);
    if (bytes && keys) appendFileSync(process.env.KINDS_EVENTS, `${JSON.stringify({ k: bytes })}\n`);
    input = at < 0 ? '' : input.slice(at);
    const end = input.indexOf('\x1b\\');
    if (end < 0) break;
    const string = input.slice(0, end);
    input = input.slice(end + 2);
    if (!string.startsWith('\x1b_tsp;e;')) continue;
    const event = JSON.parse(string.slice(8));
    if (event.ev === 'error' && process.env.KINDS_ERRORS) appendFileSync(process.env.KINDS_ERRORS, `${JSON.stringify(event)}\n`);
    if (!reports.has(event.ev) && process.env.KINDS_EVENTS) appendFileSync(process.env.KINDS_EVENTS, `${JSON.stringify(event)}\n`);
  }
});

const apc = (m) => {
  const params = Object.entries(m.params ?? {}).map(([k, v]) => `${k}=${v};`).join('');
  // A blob's body is its base64 text, not JSON.
  const body = m.verb === 'b' ? m.body : JSON.stringify(m.body);
  return `\x1b_tsp;${m.verb};${params}${body}\x1b\\`;
};

const start = Date.now();
for (const m of out) {
  const wait = (m.t ?? 0) - (Date.now() - start);
  if (wait > 0) await new Promise((done) => setTimeout(done, wait));
  process.stdout.write(apc(m));
}
