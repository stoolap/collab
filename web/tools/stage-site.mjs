// Stage the tested replay document and its local assets without changing them.
import assert from "node:assert/strict";
import { copyFile, mkdir, readFile, writeFile } from "node:fs/promises";
import { dirname, join } from "node:path";

const [bundle, source] = process.argv.slice(2);
const manifest = JSON.parse(await readFile(join(bundle, ".vite/manifest.json"), "utf8"));
const entry = "site-replay.html";
const files = new Set(["opening.jsonl", "approve.jsonl", "send-back.jsonl"]);

function include(key) {
  const { file, imports, dynamicImports, assets, css } = manifest[key];
  if (files.has(file)) return;
  files.add(file);
  for (const dependency of [...imports ?? [], ...dynamicImports ?? []]) include(dependency);
  for (const asset of [...assets ?? [], ...css ?? []]) files.add(asset);
}

include(entry);
files.add(entry);
for (const file of files) {
  assert(file === entry || /^(?:assets\/[\w.-]+|[\w-]+\.jsonl)$/.test(file), "Expected a local site asset.");
  const dest = join(source, "assets/session", file);
  await mkdir(dirname(dest), { recursive: true });
  await copyFile(join(bundle, file), dest);
}
await mkdir(join(source, "_data"), { recursive: true });
await writeFile(join(source, "_data/session.json"), JSON.stringify({ frame: `/assets/session/${entry}` }));
