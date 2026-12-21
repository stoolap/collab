import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';
import { publishLive } from './live-package.mjs';

function packageDirs(t) {
  const root = mkdtempSync(join(tmpdir(), 'collab-live-test-'));
  t.after(() => rmSync(root, { force: true, recursive: true }));
  const stage = join(root, 'stage');
  mkdirSync(join(stage, 'assets'), { recursive: true });
  writeFileSync(join(stage, 'assets', 'favicon.svg'), '<svg/>');
  writeFileSync(join(stage, 'licenses.txt'), 'licenses');
  writeFileSync(join(stage, 'live.html'), '<script src="/assets/live.js"></script>');
  writeFileSync(join(stage, 'assets', 'live.js'), 'export {};');
  return [stage, join(root, 'dest')];
}

test('the live package publishes a sorted manifest of the staged bytes', (t) => {
  const [stage, dest] = packageDirs(t);
  publishLive(stage, dest);
  assert.equal(existsSync(stage), false);
  const files = ['assets/favicon.svg', 'assets/live.js', 'licenses.txt', 'live.html'];
  assert.equal(readFileSync(join(dest, 'SHA256SUMS'), 'utf8'), files.map(file =>
    `${createHash('sha256').update(readFileSync(join(dest, file))).digest('hex')}  ${file}\n`).join(''));
});

for (const [name, alter, error] of [
  ['missing asset', stage => rmSync(join(stage, 'assets', 'favicon.svg')), /Incomplete web build/],
  ['unexpected file', stage => writeFileSync(join(stage, 'framework.html'), ''), /Unexpected file/],
  ['unexpected asset', stage => mkdirSync(join(stage, 'assets', 'other')), /Unexpected web asset/],
  ['inline script', stage => writeFileSync(join(stage, 'live.html'), '<script>void 0;</script>'), /external scripts/],
  ['data URL', stage => writeFileSync(join(stage, 'live.html'), '<img src="data:image/png;base64,">'), /external scripts/],
]) {
  test(`invalid live package: ${name}`, (t) => {
    const [stage, dest] = packageDirs(t);
    alter(stage);
    assert.throws(() => publishLive(stage, dest), error);
    assert.equal(existsSync(dest), false);
  });
}

test('the live package does not replace an existing destination', (t) => {
  const [stage, dest] = packageDirs(t);
  mkdirSync(dest);
  assert.throws(() => publishLive(stage, dest), /already exists/);
  assert.equal(existsSync(join(dest, 'SHA256SUMS')), false);
});
