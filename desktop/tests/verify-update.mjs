import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
import {test} from 'node:test';
import {verifyUpdate} from '../package/verify-update.mjs';

// The fixture that the Rust updater test verifies with the plugin itself.
const rust = readFileSync(new URL('../src/update/fake_release.rs', import.meta.url), 'utf8');
const key = /const KEY: &str =\s+"([^"]+)"/.exec(rust)[1];
const signature = [.../const SIGNATURE: &str = concat!\(([^)]+)\)/.exec(rust)[1].matchAll(/"([^"]+)"/g)].map(m => m[1]).join('');
const bytes = Buffer.from('collab update test package');

test('an update passes only with its own bytes, key, comment and version', () => {
  verifyUpdate(bytes, signature, key, '1.0.0');
  assert.throws(() => verifyUpdate(Buffer.from('damaged'), signature, key, '1.0.0'), /does not match the package/);
  assert.throws(() => verifyUpdate(bytes, signature, key, '2.0.0'), /signed for version 1\.0\.0, not 2\.0\.0/);
  const change = (text, from, to) => Buffer.from(Buffer.from(text, 'base64').toString().replace(from, to)).toString('base64');
  assert.throws(() => verifyUpdate(bytes, change(signature, 'version:1.0.0', 'version:2.0.0'), key, '2.0.0'), /comment was changed/);
  const other = Buffer.from(Buffer.from(key, 'base64').toString().split('\n')[1], 'base64');
  other[2] ^= 1;
  assert.throws(() => verifyUpdate(bytes, signature, Buffer.from(`key\n${other.toString('base64')}\n`).toString('base64'), '1.0.0'), /different key/);
  assert.throws(() => verifyUpdate(bytes, signature, '', '1.0.0'), /not a Minisign value/);
});
