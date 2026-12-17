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
    return layers[layer].includes(path.split(sep)[0]);
  }
  if (isAbsolute(name) || name.startsWith("#")) return false;
  return layer === "screens" ||
    ((layer === "core" || layer === "tsp") && !/(?:^|[\/@_-])(?:collab|tern|tsp)(?:$|[\/@_-])/i.test(name));
}

test("module dependencies point from screens to independent layers", () => {
  const violations: string[] = [];
  for (const layer of Object.keys(layers) as Layer[]) {
    const dir = resolve(root, layer);
    for (const entry of readdirSync(dir, { recursive: true, withFileTypes: true })) {
      if (!entry.isFile() || !/\.[cm]?[jt]sx?$/.test(entry.name)) continue;
      const file = resolve(entry.parentPath, entry.name);
      if ((layer === "engine" || layer === "link") && /\.[jt]sx$/.test(entry.name)) {
        violations.push(`${relative(root, file)} → JSX`);
      }
      const source = readFileSync(file, "utf8");
      const { importedFiles, referencedFiles, typeReferenceDirectives } = ts.preProcessFile(source, true, true);
      if (layer === "tsp" && /\bcollab\b/i.test(source)) violations.push(`${relative(root, file)} → application name`);
      for (const { fileName } of [...importedFiles, ...referencedFiles, ...typeReferenceDirectives]) {
        if (!canImport(layer, file, fileName)) violations.push(`${relative(root, file)} → ${fileName}`);
      }
    }
  }
  expect(violations).toEqual([]);
});

test("engine cannot import a view, and core cannot import Collab or TSP", () => {
  expect(canImport("engine", resolve(root, "engine/index.ts"), "react/jsx-runtime")).toBe(false);
  expect(canImport("engine", resolve(root, "engine/index.ts"), "../screens/main")).toBe(false);
  expect(canImport("core", resolve(root, "core/index.ts"), "@tern/tsp")).toBe(false);
  expect(canImport("core", resolve(root, "core/index.ts"), "../engine")).toBe(false);
  expect(canImport("core", resolve(root, "core/index.ts"), "react")).toBe(true);
  expect(canImport("screens", resolve(root, "screens/main.tsx"), "../engine")).toBe(true);
});
