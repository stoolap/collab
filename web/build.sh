#!/bin/sh
# Build a private, complete live page. The caller owns version selection.
set -eu
[ "$#" -eq 1 ] || { echo 'Usage: sh web/build.sh DIRECTORY' >&2; exit 2; }
umask 077
dest=$1
case $dest in /*) ;; *) dest=$PWD/$dest ;; esac
parent=$(dirname "$dest")
[ ! -e "$dest" ] && [ ! -L "$dest" ] || { echo 'The web install directory already exists.' >&2; exit 1; }
cd "$(dirname "$0")"
. ./deps.sh
stage=$(mktemp -d "$parent/.collab-live.XXXXXXXX")
trap 'web_work_cleanup; rm -rf "$stage"' EXIT
COLLAB_WEB_LIVE=1 ./node_modules/.bin/vite build --outDir "$stage" --emptyOutDir
node --input-type=module - "$stage" "$dest" <<'JS'
import { createHash } from 'node:crypto';
import { lstatSync, readdirSync, readFileSync, renameSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';

const [stage, dest] = process.argv.slice(2);
const files = [];
for (const item of readdirSync(stage, { withFileTypes: true })) {
  if (item.isFile() && ['live.html', 'licenses.txt'].includes(item.name)) files.push(item.name);
  else if (item.name === 'assets' && item.isDirectory()) {
    for (const asset of readdirSync(join(stage, 'assets'), { withFileTypes: true })) {
      if (!asset.isFile() || !/^[A-Za-z0-9_-][A-Za-z0-9._-]*$/.test(asset.name)) throw new Error('Unexpected web asset');
      files.push(`assets/${asset.name}`);
    }
  } else throw new Error('Unexpected file in the web build');
}
if (!['live.html', 'licenses.txt', 'assets/favicon.svg'].every(path => files.includes(path))) throw new Error('Incomplete web build');
const html = readFileSync(join(stage, 'live.html'), 'utf8');
if ([...html.matchAll(/<script\b[^>]*>/gi)].some(([tag]) => !/\bsrc=/.test(tag)) || /\b(?:src|href)=["']data:/i.test(html)) {
  throw new Error('The web page must use external scripts and assets');
}
writeFileSync(join(stage, 'SHA256SUMS'), files.sort().map(path =>
  `${createHash('sha256').update(readFileSync(join(stage, path))).digest('hex')}  ${path}\n`).join(''));
if (lstatSync(dest, { throwIfNoEntry: false })) throw new Error('The web install directory already exists');
renameSync(stage, dest);
JS
