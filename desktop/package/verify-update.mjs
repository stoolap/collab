// Check an updater package as the installed app will: its .sig must match the
// public key in the updater configuration and carry this exact version.
// Usage: node desktop/package/verify-update.mjs PACKAGE VERSION [CONFIG]
import {createHash, createPublicKey, verify} from 'node:crypto';
import {readFileSync} from 'node:fs';
import {fileURLToPath} from 'node:url';

const decode = text => Buffer.from(text, 'base64');
const lines = text => decode(text).toString('utf8').split(/\r?\n/);

export function verifyUpdate(bytes, signature, pubkey, version) {
  const key = decode(lines(pubkey)[1] ?? '');
  const [, sig64 = '', comment = '', global64 = ''] = lines(signature);
  const sig = decode(sig64), trusted = comment.replace(/^trusted comment: /, '');
  if (key.length !== 42 || sig.length !== 74) throw Error('The update key or signature is not a Minisign value.');
  if (!key.subarray(2, 10).equals(sig.subarray(2, 10))) throw Error('The update was signed with a different key.');
  if (sig.subarray(0, 2).toString() !== 'ED') throw Error('The update signature does not use the prehashed format.');
  const publicKey = createPublicKey({key: {kty: 'OKP', crv: 'Ed25519', x: key.subarray(10).toString('base64url')}, format: 'jwk'});
  const signed = createHash('blake2b512').update(bytes).digest(), value = sig.subarray(10);
  if (!verify(null, signed, publicKey, value)) throw Error('The update signature does not match the package.');
  if (!verify(null, Buffer.concat([value, Buffer.from(trusted)]), publicKey, decode(global64))) throw Error('The signed comment was changed.');
  const found = trusted.split('\t').find(field => field.startsWith('version:'))?.slice(8);
  if (found !== version) throw Error(`The update is signed for version ${found}, not ${version}.`);
}

if (process.argv[1] === fileURLToPath(import.meta.url)) {
  const [file, version, config = fileURLToPath(new URL('../updater.conf.json', import.meta.url))] = process.argv.slice(2);
  try {
    const {pubkey} = JSON.parse(readFileSync(config, 'utf8')).plugins.updater;
    verifyUpdate(readFileSync(file), readFileSync(`${file}.sig`, 'utf8'), pubkey, version);
  } catch (error) {
    console.error(error.message);
    process.exit(1);
  }
}
