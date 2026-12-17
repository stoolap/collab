import { readdirSync, readFileSync } from "node:fs";
import { dirname, isAbsolute, relative, resolve, sep } from "node:path";
import { fileURLToPath } from "node:url";
import ts from "typescript";
import { expect, test } from "vitest";

const root = fileURLToPath(new URL("./", import.meta.url));
const layers = {
  engine: ["engine"],
  link: ["link"],
  core: ["core"],
  tsp: ["tsp", "engine"],
  screens: ["screens", "core", "engine", "link"],
};
type Layer = keyof typeof layers;

function canImport(layer: Layer, file: string, name: string) {
  if (name.startsWith(".")) {
    const path = relative(root, resolve(dirname(file), name));
    // Remove this exception with the prototype Markdown view.
    if (relative(root, file) === ["core", "Markdown.tsx"].join(sep) && path === ["tsp", "markdown-tokens"].join(sep)) return true;
    return layers[layer].includes(path.split(sep)[0]);
  }
  if (isAbsolute(name) || name.startsWith("#")) return false;
  return layer === "screens" ||
    ((layer === "core" || layer === "tsp") && !/(?:^|[\/@_-])(?:collab|tern|tsp)(?:$|[\/@_-])/i.test(name));
}

const hasAppIdentity = (source: string) => /\b(?:collab|dock\.(?:line|tray))\b/i.test(source);

test("module dependencies point from screens to independent layers", () => {
  const violations: string[] = [];
  for (const layer of Object.keys(layers) as Layer[]) {
    const dir = resolve(root, layer);
    for (const entry of readdirSync(dir, { recursive: true, withFileTypes: true })) {
      if (!entry.isFile()) continue;
      const file = resolve(entry.parentPath, entry.name);
      const code = /\.[cm]?[jt]sx?$/.test(entry.name);
      if (!code && !(layer === "tsp" && file.endsWith(".css"))) continue;
      const source = readFileSync(file, "utf8");
      if (layer === "tsp" && hasAppIdentity(source)) violations.push(`${relative(root, file)} → application identity`);
      if (!code) continue;
      if ((layer === "engine" || layer === "link") && /\.[jt]sx$/.test(entry.name)) {
        violations.push(`${relative(root, file)} → JSX`);
      }
      const { importedFiles, referencedFiles, typeReferenceDirectives } = ts.preProcessFile(source, true, true);
      for (const { fileName } of [...importedFiles, ...referencedFiles, ...typeReferenceDirectives]) {
        if (!canImport(layer, file, fileName)) violations.push(`${relative(root, file)} → ${fileName}`);
      }
    }
  }
  expect(violations).toEqual([]);
});

test("the TSP identity guard rejects app IDs and roles, not protocol regions", () => {
  expect(hasAppIdentity(`child("dock.line.ed")`)).toBe(true);
  expect(hasAppIdentity(`[data-id="dock.tray"]{}`)).toBe(true);
  expect(hasAppIdentity(`[data-role="collab.task"]{}`)).toBe(true);
  expect(hasAppIdentity(`"main", "dock", "layer", ".sf-main"`)).toBe(false);
});

test("engine cannot import a view, and core cannot import Collab or TSP", () => {
  expect(canImport("engine", resolve(root, "engine/index.ts"), "react/jsx-runtime")).toBe(false);
  expect(canImport("engine", resolve(root, "engine/index.ts"), "../screens/main")).toBe(false);
  expect(canImport("core", resolve(root, "core/index.ts"), "@tern/tsp")).toBe(false);
  expect(canImport("core", resolve(root, "core/index.ts"), "../engine")).toBe(false);
  expect(canImport("core", resolve(root, "core/index.ts"), "../tsp/markdown-tokens")).toBe(false);
  expect(canImport("core", resolve(root, "core/Markdown.tsx"), "../tsp/markdown")).toBe(false);
  expect(canImport("tsp", resolve(root, "tsp/index.tsx"), "../core/Markdown")).toBe(false);
  expect(canImport("core", resolve(root, "core/index.ts"), "react")).toBe(true);
  expect(canImport("screens", resolve(root, "screens/main.tsx"), "../engine")).toBe(true);
});
