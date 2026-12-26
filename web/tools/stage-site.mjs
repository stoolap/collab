// Stage only the public player and its required files, not the proof page.
import assert from "node:assert/strict";
import { copyFile, mkdir, readFile, writeFile } from "node:fs/promises";
import { dirname, join } from "node:path";

const [bundle, source] = process.argv.slice(2);
const manifest = JSON.parse(await readFile(join(bundle, ".vite/manifest.json"), "utf8"));
const entry = "src/pages/site-replay.ts";
const files = new Set(["approve.jsonl", "send-back.jsonl"]);

function include(key) {
  const { file, imports, dynamicImports, assets, css } = manifest[key];
  if (files.has(file)) return;
  files.add(file);
  for (const dependency of [...imports ?? [], ...dynamicImports ?? []]) include(dependency);
  for (const asset of [...assets ?? [], ...css ?? []]) files.add(asset);
}

include(entry);
for (const file of files) {
  assert(/^(?:assets\/[\w.-]+|[\w-]+\.jsonl)$/.test(file), "Expected a local site asset.");
  const dest = join(source, "assets/session", file);
  await mkdir(dirname(dest), { recursive: true });
  await copyFile(join(bundle, file), dest);
}
await mkdir(join(source, "_data"), { recursive: true });
await writeFile(join(source, "_data/session.json"), JSON.stringify({ module: `/assets/session/${manifest[entry].file}` }));
