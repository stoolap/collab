// @vitest-environment jsdom
import { readdirSync, readFileSync } from "node:fs";
import { dirname, isAbsolute, relative, resolve, sep } from "node:path";
import { parse } from "postcss";
import ts from "typescript";
import { expect, test } from "vitest";
import { rendererFamilies } from "../tsp";

const root = resolve("src");
const layers = {
  engine: ["engine"],
  link: ["link"],
  tsp: ["tsp", "engine"],
};
type Layer = keyof typeof layers;

function canImport(layer: Layer, file: string, name: string) {
  if (name.startsWith(".")) {
    const path = relative(root, resolve(dirname(file), name));
    const from = relative(root, file).split(sep);
    const to = path.split(sep);
    if (from[0] === "tsp" && (from[1] === "input" || from[1] === "content") && to[0] === "tsp" && to[1] === "kinds") {
      return false;
    }
    return layers[layer].includes(path.split(sep)[0]);
  }
  if (isAbsolute(name) || name.startsWith("#")) return false;
  if (name.startsWith("@tauri-apps/")) return relative(root, file) === "link/desktop.ts" && name === "@tauri-apps/api/core";
  return layer === "tsp" && !/(?:^|[\/@_-])(?:collab|tern|tsp)(?:$|[\/@_-])/i.test(name);
}

// The Web's reserved view roles are renderer vocabulary, not app IDs or action names.
const hasAppIdentity = (source: string) => /\b(?:collab\b(?!\.view\.|\\\.view\\\.)|dock\.(?:line|tray)\b)/i.test(source);

test("the engine and link are independent of the TSP view", () => {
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
  expect(hasAppIdentity(`[data-role="collab.view.tray"]{}`)).toBe(false);
  expect(hasAppIdentity(String.raw`/^collab\.view\.status\./`)).toBe(false);
  expect(hasAppIdentity(`"main", "dock", "layer", ".cb-main"`)).toBe(false);
});

test("engine cannot import a view and TSP cannot import an app or transport", () => {
  expect(canImport("engine", resolve(root, "engine/index.ts"), "react/jsx-runtime")).toBe(false);
  expect(canImport("engine", resolve(root, "engine/index.ts"), "../tsp")).toBe(false);
  expect(canImport("tsp", resolve(root, "tsp/index.tsx"), "../link")).toBe(false);
  expect(canImport("tsp", resolve(root, "tsp/index.tsx"), "@tern/tsp")).toBe(false);
  expect(canImport("tsp", resolve(root, "tsp/index.tsx"), "react")).toBe(true);
  expect(canImport("tsp", resolve(root, "tsp/index.tsx"), "../engine")).toBe(true);
});

test("TSP input and content cannot import kinds", () => {
  expect(canImport("tsp", resolve(root, "tsp/input/fields.ts"), "../kinds/editor")).toBe(false);
  expect(canImport("tsp", resolve(root, "tsp/content/blobs.ts"), "../kinds/image")).toBe(false);
  expect(canImport("tsp", resolve(root, "tsp/input/fields.ts"), "../store")).toBe(true);
});

function misplacedFiles(files: string[]): string[] {
  const support = new Set([
    "tsp/index.tsx", "tsp/view.tsx", "tsp/store.ts", "tsp/common.tsx", "tsp/parts.ts", "tsp/effects.ts",
    "tsp/terminal.ts", "tsp/sheet.ts", "tsp/theme.css", "tsp/TERN-LICENSE.txt",
    "tsp/role-names.ts", "tsp/role-prefixes.txt",
    "tsp/input/fields.ts", "tsp/input/form.ts", "tsp/input/keys.ts", "tsp/input/position.ts", "tsp/input/return-focus.ts", "tsp/input/scroll-intent.ts", "tsp/input/tray-keys.ts", "tsp/input/typed.ts",
    "tsp/content/blobs.ts", "tsp/content/highlight.tsx", "tsp/content/markdown-tokens.ts", "tsp/content/svg.ts",
    "tsp/content/line-lexer.ts", "tsp/content/source-color-worker.ts", "tsp/content/source-colors.ts",
    "tsp/content/source-grammar.ts", "tsp/content/source-syntax.tsx",
  ]);
  return files.flatMap(file => {
    if (!file.includes("/")) return [`src/${file}: use a source subdirectory`];
    if (file.startsWith("tsp/") && !file.startsWith("tsp/kinds/") && !support.has(file)) {
      return [`src/${file}: only core, input, and content support files belong outside tsp/kinds/`];
    }
    return [];
  });
}

test("source files have a subdirectory and TSP renderers belong in kinds", () => {
  const files = readdirSync(root, { recursive: true, withFileTypes: true })
    .filter(entry => !entry.isDirectory())
    .map(entry => relative(root, resolve(entry.parentPath, entry.name)).split(sep).join("/"));
  expect(misplacedFiles(files)).toEqual([]);
  expect(misplacedFiles([
    "live-page.ts", "tsp/index.tsx", "tsp/content/highlight.tsx", "tsp/kinds/controls.tsx",
    "tsp/button.tsx", "tsp/other/chart.tsx", "tsp/input/editor.tsx",
  ])).toEqual([
    "src/live-page.ts: use a source subdirectory",
    "src/tsp/button.tsx: only core, input, and content support files belong outside tsp/kinds/",
    "src/tsp/other/chart.tsx: only core, input, and content support files belong outside tsp/kinds/",
    "src/tsp/input/editor.tsx: only core, input, and content support files belong outside tsp/kinds/",
  ]);
});

const disabledOpacity = /\b(?:aria-disabled|disabled)\b|\.cb-item\.off\b|\.cb-picker-(?:hact|row|btn)\.off\b|\.cb-picker-(?:scope|level)\.dis\b/;
const shapeOpacity = new Set([
  '.cb-chart[data-kind="spark"] .b', ".cb-chart .mk::before", ".cb-code-file", ".cb-tape .cb-tape-cur",
  ".cb-tape .cb-tape-cmdtick", ".cb-tape .cb-tape-cmdtick.alt", ".cb-caret", ".cb-spindle > i:nth-child(2)",
  ".cb-spindle > i:nth-child(3)", ".cb-progress.indeterminate .fill",
]);
const shapeAnimations = new Set(["cb-dot", "cb-ember", "cb-tape-breathe", "cb-tray-breathe", "cb-member-pulse"]);

function interactionBackgroundViolations(css: string, file: string): string[] {
  const violations: string[] = [];
  parse(css, { from: file }).walkDecls(/^background(?:-|$)/, ({ value, parent, source }) => {
    if (parent?.type === "rule" && /:(?:hover|active)\b/.test(parent.selector) &&
        /\bvar\(\s*--(?:outline|theme-border)\s*[,)]/.test(value)) {
      violations.push(`${file}:${source?.start?.line}: use an interaction fill, not a border color`);
    }
  });
  return violations;
}

test("hover and active backgrounds do not use border colors", () => {
  const files = [...pageSources()].filter(([file]) => file.endsWith(".css"));
  expect(files.flatMap(([file, css]) => interactionBackgroundViolations(css, file))).toEqual([]);
  expect(interactionBackgroundViolations(`.item { background: var(--outline); }
.item:hover { border: 1px solid var(--outline); }
.item:is(:hover, :active) { background-color: var(--fill, var(--theme-border)); }`, "sample.css"))
    .toEqual(["sample.css:3: use an interaction fill, not a border color"]);
});

function colorViolations(css: string, file: string): string[] {
  const violations: string[] = [];
  const probe = document.createElement("span").style;
  parse(css, { from: file }).walkDecls(({ prop, value, parent, source }) => {
    const selectors = parent?.type === "rule" ? parent.selectors : [];
    if (/^(-webkit-)?mask(?:-|$)/.test(prop) ||
        (file === "tsp/kinds/ansi.css" && selectors.length === 1 && selectors[0] === ".cb-ansi" && /^--ansi(?:[0-9]|1[0-5])$/.test(prop))) return;
    const at = `${file}:${source?.start?.line}`;
    const values = value.replace(/"(?:\\.|[^"\\])*"|'(?:\\.|[^'\\])*'|url\([^)]+\)/g, "");
    const literal = /#[\da-f]{3,8}\b|\b(?:rgba?|hsla?|hwb|lab|lch|oklab|color|light-dark)\(|\boklch\((?!from\s+var\()/i;
    const paints = /^(?:--|(?:background|border|outline|shadow|fill|stroke|color|text-(?:decoration|emphasis|shadow)|caret-color|scrollbar-color|filter|stop-color|accent-color|column-rule|box-shadow)\b)/;
    const named = paints.test(prop) && (values.match(/(?<![\w-])[a-z]+(?![\w(-])/gi) ?? []).some(word => {
      if (/^(?:inherit|initial|unset|revert|currentcolor|transparent)$/i.test(word)) return false;
      probe.color = "";
      probe.color = word;
      return !!probe.color;
    });
    if (literal.test(values) || named) violations.push(`${at}: use a theme color (${prop})`);
    const animation = parent?.parent?.type === "atrule" && parent.parent.name === "keyframes" &&
      shapeAnimations.has(parent.parent.params);
    const opacityException = selectors.length > 0 && selectors.every(selector =>
      disabledOpacity.test(selector) || shapeOpacity.has(selector));
    if ((prop === "color" && /\bcolor-mix\(/i.test(values)) ||
        (prop === "opacity" && !/^(?:0|1|0%|100%)$/.test(values) &&
          !opacityException && !animation)) {
      violations.push(`${at}: do not fade readable text (${prop})`);
    }
  });
  return violations;
}

test("family and connection CSS use the palette and keep readable text opaque", () => {
  const files = [...pageSources()].filter(([file]) => file === "pages/live.css" ||
    (file.startsWith("tsp/kinds/") && file.endsWith(".css")));
  expect(files.flatMap(([file, css]) => colorViolations(css, file))).toEqual([]);
  expect(colorViolations(`.label {
    background: linear-gradient(rebeccapurple, var(--theme-page));
    color: color-mix(in srgb, var(--theme-text) 60%, transparent);
    opacity: .6;
  }
  .button:disabled { opacity: .4; }
  .mask { mask-image: linear-gradient(#000, transparent); }
  .ansi { color: rgb(0 0 0 / 60%); }
  .label, .button:disabled { opacity: .4; }
  .list { scrollbar-color: #888 transparent; }`, "tsp/kinds/sample.css")).toEqual([
    "tsp/kinds/sample.css:2: use a theme color (background)",
    "tsp/kinds/sample.css:3: do not fade readable text (color)",
    "tsp/kinds/sample.css:4: do not fade readable text (opacity)",
    "tsp/kinds/sample.css:8: use a theme color (color)",
    "tsp/kinds/sample.css:9: do not fade readable text (opacity)",
    "tsp/kinds/sample.css:10: use a theme color (scrollbar-color)",
  ]);
});

function typographyViolations(css: string, file: string) {
  const violations: string[] = [];
  parse(css, { from: file }).walkDecls(({ prop, value, source }) => {
    if (!/^(?:font(?:-family|-size|-weight|-variant-numeric)?|line-height|letter-spacing)$/.test(prop)) return;
    if (/^(inherit|initial|unset|revert(?:-layer)?|normal)$/.test(value)) return;
    const literals = value.replace(/var\(--[\w-]+(?:,\s*var\(--[\w-]+\))?\)/g, "").replace(/[\s/]/g, "");
    if (literals) violations.push(`${file}:${source?.start?.line}: use the type scale (${prop})`);
  });
  return violations;
}

test("page and surface CSS use the theme's type scale", () => {
  const files = [...pageSources()].filter(([file]) => file.endsWith(".css") && file !== "tsp/theme.css");
  for (const page of ["framework.html", "live.html"]) {
    const source = readFileSync(page, "utf8");
    for (const block of source.matchAll(/<style\b[^>]*>([\s\S]*?)<\/style>/g)) {
      const line = source.slice(0, block.index).split("\n").length;
      files.push([page, "\n".repeat(line - 1) + block[1]]);
    }
  }
  expect(files.flatMap(([file, css]) => typographyViolations(css, file))).toEqual([]);
  expect(typographyViolations(`.sample {
    font: 500 var(--theme-ui-size)/var(--theme-ui-line) var(--theme-sans);
    font-family: Arial;
    font-size: var(--local, 14px);
    font-weight: var(--theme-medium);
    line-height: inherit;
    letter-spacing: -.01em;
  }`, "sample.css")).toEqual([
    "sample.css:2: use the type scale (font)", "sample.css:3: use the type scale (font-family)",
    "sample.css:4: use the type scale (font-size)", "sample.css:7: use the type scale (letter-spacing)",
  ]);
});

function measureViolations(css: string, file: string) {
  const violations: string[] = [];
  parse(css, { from: file }).walkDecls(({ prop, value, source }) => {
    // Keep fallbacks to var() visible. The name itself is not a value.
    const values = value.replace(/--[\w-]+/g, "");
    const space = /^(?:padding|scroll-padding|margin|inset)(?:-|$)|^(?:(?:row|column)-)?gap$/.test(prop)
      || /^(?:top|right|bottom|left)$/.test(prop) || /^--(?:[\w-]+-)?(?:gap|radius|inset|padding)$/.test(prop);
    const radius = /^border(?:-[\w-]+)?-radius$/.test(prop);
    const shadow = /shadow$/.test(prop);
    const motion = /^(?:animation|transition)(?:-|$)/.test(prop);
    const lengths = values.match(/[-+]?(?:\d*\.)?\d+(?:px|r?em|ch|ex|(?:[dls])?v[wh]|vmin|vmax)\b/gi) ?? [];
    const nonzero = lengths.filter(n => parseFloat(n) !== 0);
    // Zero offsets and a one-pixel line are not elevations. Percentages and masks are not layout measures.
    const onePixelLine = nonzero.length === 1 && /(?:^|,\s*)(?:inset )?(?:-?1px 0(?: 0)?|0 -?1px 0|0 0 0 1px)\s/.test(values);
    const literal = (space || radius) && nonzero.length > 0
      || shadow && nonzero.length > 0 && !onePixelLine
      || motion && /(?:^|[\s,(])(?:\d*\.)?\d+m?s\b/i.test(values);
    if (literal) violations.push(`${file}:${source?.start?.line}: use a theme measure (${prop})`);
  });
  return violations;
}

test("family and connection CSS use theme measures", () => {
  const files = [...pageSources()].filter(([file]) => file === "pages/live.css" ||
    (file.startsWith("tsp/kinds/") && file.endsWith(".css")));
  expect(files.flatMap(([file, css]) => measureViolations(css, file))).toEqual([]);
  expect(measureViolations(`.sample {
    padding: var(--theme-space-4, 4px);
    gap: 8px;
    margin: auto 0 10%;
    inset: 0px;
    border-start-start-radius: 8px;
    box-shadow: inset 0 0 0 1px var(--theme-border);
    box-shadow: 0 4px 12px var(--theme-shadow-raised);
    animation: pulse .3s ease-out;
    transition: opacity var(--theme-motion-short);
    mask-image: linear-gradient(black 20%, transparent);
    --gap: 3px;
    box-shadow: 0 0 1px var(--theme-text);
    box-shadow: var(--theme-elevation-raised), inset 0 0 0 1px var(--theme-border);
  }`, "sample.css")).toEqual([
    "sample.css:2: use a theme measure (padding)", "sample.css:3: use a theme measure (gap)",
    "sample.css:6: use a theme measure (border-start-start-radius)", "sample.css:8: use a theme measure (box-shadow)",
    "sample.css:9: use a theme measure (animation)", "sample.css:12: use a theme measure (--gap)",
    "sample.css:13: use a theme measure (box-shadow)",
  ]);
});

// One neutral line colour, the composer's border (--theme-line). A border, an outline,
// a ring or separator drawn as a shadow, and a 1 px line drawn as a background take it or an ink with
// a meaning (accent, state, member); never a neutral ink of their own.
const neutralInk = /var\(--(?:theme-border|theme-text|theme-muted|theme-faint|t[1-4]|cb-t3|outline|l\d|cb-l1|cb-ring|border)\)|#[\da-f]{3,8}\b|\b(?:rgba?|hsla?)\(/i;
const lineNames = /--(?:outline|l[12]|cb-l1|cb-ring|border):/;
// Kept on purpose, each with its reason.
const keptLines = new Set([
  "tsp/theme.css --theme-line", // the token itself
  "tsp/theme.css --theme-avatar-edge", // part of the avatar's pixel art
  "tsp/theme.css --theme-raised-surface-edge", // the shadow's darkest pixel, not a line
  "tsp/theme.css --theme-picker-scope-edge", // marks the selected scope
  "tsp/kinds/el.css :where(.cb-el[aria-checked])", // a control's boundary; darkens on hover
  "tsp/kinds/el.css :where(.cb-el[aria-checked]:hover)",
  "tsp/kinds/work.css .cb-ck-item:is(.st-pending, .st-active) .cb-ck-g", // a task's state glyph
  "tsp/kinds/tape.css .cb-tape .cb-tape-mt", // the time scale's tick marks
  "tsp/kinds/tape.css .cb-tape .cb-tape-gl", // the time grid, see-through where it crosses a span
]);

function shadowLines(value: string) {
  // A layer with no blur that is offset by a pixel or spread is a line; a blurred layer is depth.
  const layers = [""];
  let depth = 0;
  for (const char of value) {
    depth += char === "(" ? 1 : char === ")" ? -1 : 0;
    if (char === "," && depth === 0) layers.push("");
    else layers[layers.length - 1] += char;
  }
  return layers.filter(layer => {
    const lengths = (layer.replace(/var\([^)]*\)|color-mix\(.*\)|\b(?:rgba?|hsla?)\([^)]*\)/g, "")
      .match(/-?(?:\d*\.)?\d+(?:px)?\b/g) ?? []).map(parseFloat);
    return lengths.length >= 2 && !(lengths[2] > 0);
  });
}

function lineViolations(css: string, file: string) {
  const violations: string[] = [];
  parse(css, { from: file }).walkDecls(decl => {
    const { prop, value, source, parent } = decl;
    const owner = parent?.type === "rule" ? (parent as { selector: string }).selector : "";
    if (keptLines.has(`${file} ${prop.startsWith("--") ? prop : owner}`)) return;
    const thin = parent?.type === "rule" && (parent as { nodes: { type: string; prop?: string; value?: string }[] }).nodes
      .some(n => n.type === "decl" && /^(?:width|height|inline-size|block-size)$/.test(n.prop!) && /^(?:1px|var\(--theme-space-1\))$/.test(n.value!));
    const border = /^(?:border|outline|column-rule)(?:-|$)/.test(prop) && !/(?:radius|width|style|offset|collapse|spacing|image)$/.test(prop);
    const shadow = prop === "box-shadow" || /^--[\w-]*(?:shadow|edge|ring|divider|line)$/.test(prop) && /\dpx/.test(value);
    const inks = border ? [value] : shadow ? shadowLines(value) : thin && /^background(?:-color)?$/.test(prop) ? [value] : [];
    if (inks.some(ink => neutralInk.test(ink))) violations.push(`${file}:${source?.start?.line}: use var(--theme-line) (${prop})`);
  });
  if (lineNames.test(css)) violations.push(`${file}: a line colour of its own; use var(--theme-line)`);
  return violations;
}

test("neutral lines use the one line colour", () => {
  expect([...pageSources()].filter(([file]) => file.endsWith(".css"))
    .flatMap(([file, css]) => lineViolations(css, file))).toEqual([]);
  expect(lineViolations(`.a { border: 1px solid var(--theme-border); }
.b { box-shadow: inset 0 -1px 0 color-mix(in srgb, var(--t1) 9%, transparent), 0 8px 20px var(--theme-shadow-raised); }
.c { width: 1px; background: var(--theme-muted); }
.d { border-top: 1px solid var(--theme-line); box-shadow: 0 4px 12px rgb(0 0 0 / 20%); }
.e { border-left: 2px solid var(--theme-accent); outline: 2px solid var(--theme-accent); }
.f { --l1: color-mix(in srgb, var(--t1) 10%, transparent); }`, "sample.css")).toEqual([
    "sample.css:1: use var(--theme-line) (border)", "sample.css:2: use var(--theme-line) (box-shadow)",
    "sample.css:3: use var(--theme-line) (background)", "sample.css: a line colour of its own; use var(--theme-line)",
  ]);
});

test("physical and logical insets enforce the same theme rule", () => {
  expect(measureViolations(`.sample {
    inset: auto 10px 4px;
    left: 10px;
    right: var(--theme-space-10, 10px);
    bottom: calc(50% + 4px);
    top: -4px;
    inset-block-end: 4px;
    top: 0;
    bottom: 0px;
    left: 50%;
    right: var(--theme-space-4);
  }`, "sample.css")).toEqual([
    "sample.css:2: use a theme measure (inset)", "sample.css:3: use a theme measure (left)",
    "sample.css:4: use a theme measure (right)", "sample.css:5: use a theme measure (bottom)",
    "sample.css:6: use a theme measure (top)", "sample.css:7: use a theme measure (inset-block-end)",
  ]);
});

function runtimeImports(file: string, source: string): string[] {
  const imports: string[] = [];
  const tree = ts.createSourceFile(file, source, ts.ScriptTarget.Latest, true);
  const onlyTypes = (elements: readonly (ts.ImportSpecifier | ts.ExportSpecifier)[]) =>
    elements.length > 0 && elements.every(element => element.isTypeOnly);
  function visit(node: ts.Node) {
    let from: ts.Node | undefined;
    if (ts.isImportDeclaration(node)) {
      const clause = node.importClause;
      const names = clause?.namedBindings;
      if (!clause?.isTypeOnly && (clause?.name || !names || !ts.isNamedImports(names) || !onlyTypes(names.elements))) {
        from = node.moduleSpecifier;
      }
    } else if (ts.isExportDeclaration(node)) {
      const names = node.exportClause;
      if (!node.isTypeOnly && (!names || !ts.isNamedExports(names) || !onlyTypes(names.elements))) from = node.moduleSpecifier;
    } else if (ts.isCallExpression(node) && node.expression.kind === ts.SyntaxKind.ImportKeyword) {
      from = node.arguments[0];
    }
    if (from && ts.isStringLiteralLike(from)) imports.push(from.text);
    ts.forEachChild(node, visit);
  }
  visit(tree);
  return imports;
}

function sourceTarget(files: ReadonlyMap<string, string>, from: string, name: string) {
  if (!name.startsWith(".")) return;
  const path = relative(root, resolve(root, dirname(from), name)).split(sep).join("/");
  return [path, `${path}.ts`, `${path}.tsx`, `${path}/index.ts`, `${path}/index.tsx`].find(candidate => files.has(candidate));
}

function structureViolations(files: ReadonlyMap<string, string>, entries: string[]): string[] {
  const violations: string[] = [];
  const graph = new Map<string, string[]>();
  for (const [file, source] of files) {
    if (file.endsWith(".css")) continue;
    const edges: string[] = [];
    graph.set(file, edges);
    for (const specifier of runtimeImports(file, source)) {
      const [name, query] = specifier.split("?");
      if (file.startsWith("tsp/") && name.endsWith(".css") && query !== "inline") {
        violations.push(`${file}: surface CSS requires ?inline (${specifier})`);
      }
      const target = sourceTarget(files, file, name);
      if (target) edges.push(target);
    }
  }

  const visited = new Set<string>();
  const stack: string[] = [];
  function walk(file: string) {
    const at = stack.indexOf(file);
    if (at !== -1) {
      violations.push(`${file}: runtime import cycle (${[...stack.slice(at), file].join(" → ")})`);
      return;
    }
    if (visited.has(file)) return;
    visited.add(file);
    stack.push(file);
    for (const target of graph.get(file) ?? []) walk(target);
    stack.pop();
  }
  for (const entry of entries) walk(entry);
  for (const file of files.keys()) {
    if (!visited.has(file)) violations.push(`${file}: not reachable from a page`);
  }
  // Also detect cycles in files that are not on either page.
  for (const file of files.keys()) walk(file);
  return violations;
}

function runtimeDependencyViolations(dependencies: Record<string, string>): string[] {
  const allowed = ["@hugeicons/core-free-icons", "@tauri-apps/api", "marked", "parse5", "react", "react-dom", "refractor"];
  return [
    ...Object.keys(dependencies).filter(name => !allowed.includes(name)).map(name => `package.json: unexpected runtime dependency ${name}`),
    ...allowed.filter(name => !Object.hasOwn(dependencies, name)).map(name => `package.json: missing runtime dependency ${name}`),
  ];
}

function duplicateKinds(families: Record<string, object>): string[] {
  const seen = new Map<string, string>();
  const violations: string[] = [];
  for (const [family, table] of Object.entries(families)) {
    for (const kind of Object.keys(table)) {
      const previous = seen.get(kind);
      if (previous) violations.push(`tsp/index.tsx: kind ${kind} belongs to both ${previous} and ${family}`);
      else seen.set(kind, family);
    }
  }
  return violations;
}

function pageSources() {
  const files = new Map<string, string>();
  for (const entry of readdirSync(root, { recursive: true, withFileTypes: true })) {
    if (!entry.isFile() || !/\.(?:tsx?|css)$/.test(entry.name) || /\.(?:test|d)\.tsx?$/.test(entry.name)) continue;
    const path = resolve(entry.parentPath, entry.name);
    const file = relative(root, path).split(sep).join("/");
    if (file.startsWith("tests/")) continue;
    files.set(file, readFileSync(path, "utf8"));
  }
  return files;
}

function duplicateCssSelectors(files: ReadonlyMap<string, string>): string[] {
  const owners = new Map<string, { selector: string; context: string[]; files: Set<string> }>();
  for (const [file, css] of files) {
    if (!file.endsWith(".css")) continue;
    parse(css, { from: file }).walkRules(rule => {
      const context: string[] = [];
      for (let parent = rule.parent; parent && parent.type !== "root"; parent = parent.parent) {
        if (parent.type === "atrule") {
          if (parent.name.endsWith("keyframes")) return;
          context.unshift(`@${parent.name} ${parent.params}`);
        } else if (parent.type === "rule") context.unshift(parent.selector);
      }
      for (const selector of rule.selectors) {
        // Families can supply their own variables on the shared page and surface roots.
        if ((selector === ":root" || selector === ".cb-surface") &&
            rule.nodes.every(node => node.type === "comment" || (node.type === "decl" && node.prop.startsWith("--")))) continue;
        const key = JSON.stringify([context, selector]);
        const owner = owners.get(key) ?? { selector, context, files: new Set<string>() };
        owner.files.add(file);
        owners.set(key, owner);
      }
    });
  }
  return [...owners.values()].filter(owner => owner.files.size > 1).map(({ selector, context, files }) =>
    `${[...context, selector].join(" > ")}: ${[...files].sort().join(", ")}`);
}

test("a CSS selector has one owner in each context", () => {
  expect(duplicateCssSelectors(pageSources())).toEqual([]);
});

test("selector ownership checks lists, nested contexts and painted root rules", () => {
  const files = new Map([
    ["a.css", `
      :root, .cb-surface { --a: 1; }
      .cb-surface { color: red; }
      .only-here { color: red; } .only-here { color: blue; }
      .different { color: red; }
      @media (width > 600px) { @supports (display: grid) { .one, .shared { display: grid; } } }
      @keyframes one { to { opacity: 0; } }
    `],
    ["b.css", `
      :root, .cb-surface { --b: 2; }
      .cb-surface { color: blue; }
      @media (width > 600px) { .different, .shared { color: blue; } }
      @media (width > 600px) { @supports (display: grid) { .shared { display: grid; } } }
      @keyframes two { to { opacity: 1; } }
    `],
  ]);
  expect(duplicateCssSelectors(files)).toEqual([
    ".cb-surface: a.css, b.css",
    "@media (width > 600px) > @supports (display: grid) > .shared: a.css, b.css",
  ]);
});

function pageEntries(pages: string[]) {
  return pages.flatMap(page => {
    const html = readFileSync(resolve(root, "..", page), "utf8");
    return [...html.matchAll(/<(?:script|link)\b[^>]*\b(?:src|href)=["']\/src\/([^"']+)["']/g)].map(match => match[1]);
  });
}

test("page sources are reachable, acyclic, and keep TSP CSS on the surface", () => {
  expect(structureViolations(pageSources(), pageEntries(["live.html", "framework.html", "site-replay.html"]))).toEqual([]);
});

test("only the site uses the replay page, and it cannot reach a live transport", () => {
  const files = pageSources();
  const unreachable = (pages: string[]) => structureViolations(files, pageEntries(pages));
  expect(unreachable(["live.html", "framework.html"])).toContain("pages/site-replay.ts: not reachable from a page");
  const outsideReplay = unreachable(["site-replay.html"]);
  for (const file of files.keys()) {
    if (/^link\/(?!recording\.ts$)|^pages\/(?:connection|live-page|here)\.ts$/.test(file)) {
      expect(outsideReplay).toContain(`${file}: not reachable from a page`);
    }
  }
});

test("page source rules catch cycles, unused modules, and global TSP CSS", () => {
  const files = new Map([
    ["live-page.ts", `import "./tsp/view"; import type { T } from "./unused";`],
    ["tsp/view.tsx", `import "./view.css"; export { x } from "./child";`],
    ["tsp/child.ts", `export const x = import("./view");`],
    ["tsp/view.css", ""],
    ["unused.ts", "export type T = number;"],
  ]);
  expect(structureViolations(files, ["live-page.ts"])).toEqual([
    "tsp/view.tsx: surface CSS requires ?inline (./view.css)",
    "tsp/view.tsx: runtime import cycle (tsp/view.tsx → tsp/child.ts → tsp/view.tsx)",
    "unused.ts: not reachable from a page",
  ]);
  files.set("tsp/view.tsx", `import styles from "./view.css?inline"; export { x } from "./child"; export { styles };`);
  files.set("tsp/child.ts", `import type { V } from "./view"; import { type W } from "./view"; export type { V } from "./view";`);
  expect(structureViolations(files, ["live-page.ts"])).toEqual(["unused.ts: not reachable from a page"]);
});

// A family's table (`satisfies Renderers` or `Roles`) lives in its own file under tsp/kinds/; index.tsx only collects them.
// The TSP core around them (the files at tsp/'s root) imports no family file, so a view never depends on one family.
function familyViolations(files: ReadonlyMap<string, string>): string[] {
  const table = /\bsatisfies\s+(?:Renderers|Roles)\b/;
  const families = new Set([...files].filter(([file, source]) => file.startsWith("tsp/kinds/") && table.test(source)).map(([file]) => file));
  const violations: string[] = [];
  for (const [file, source] of files) {
    if (!file.startsWith("tsp/") || file.endsWith(".css")) continue;
    if (!file.startsWith("tsp/kinds/") && table.test(source)) violations.push(`${file}: a family table belongs in tsp/kinds/`);
    if (file === "tsp/index.tsx" || /\//.test(file.slice(4))) continue;
    for (const name of runtimeImports(file, source)) {
      const target = sourceTarget(files, file, name);
      if (target && families.has(target)) violations.push(`${file}: the TSP core imports the family ${target}`);
    }
  }
  return violations;
}

test("each family gives its table from its own file, and the TSP core imports none", () => {
  expect(familyViolations(pageSources())).toEqual([]);
  expect(familyViolations(new Map([
    ["tsp/index.tsx", `import { a } from "./kinds/a"; const b = {} satisfies Renderers;`],
    ["tsp/view.tsx", `import { A } from "./kinds/a"; import type { R } from "./kinds/b"; import { h } from "./kinds/helper";`],
    ["tsp/kinds/a.tsx", "export const a = {} satisfies Renderers;"],
    ["tsp/kinds/b.tsx", "export const b = {} satisfies Roles;"],
    ["tsp/kinds/helper.ts", "export const h = 1;"],
  ]))).toEqual([
    "tsp/index.tsx: a family table belongs in tsp/kinds/",
    "tsp/view.tsx: the TSP core imports the family tsp/kinds/a.tsx",
  ]);
});

test("package.json has only the approved runtime dependencies", () => {
  const { dependencies } = JSON.parse(readFileSync(resolve(root, "../package.json"), "utf8"));
  expect(runtimeDependencyViolations(dependencies)).toEqual([]);
  const { "react-dom": _reactDom, ...withoutReactDom } = dependencies;
  expect(runtimeDependencyViolations({ ...withoutReactDom, extra: "1" })).toEqual([
    "package.json: unexpected runtime dependency extra",
    "package.json: missing runtime dependency react-dom",
  ]);
});

test("built-in renderer families do not claim the same kind", () => {
  expect(duplicateKinds(rendererFamilies)).toEqual([]);
  const { text } = rendererFamilies.prose;
  const { seg } = rendererFamilies.chrome;
  expect(duplicateKinds({ ...rendererFamilies, controls: { ...rendererFamilies.controls, text, seg } })).toEqual([
    "tsp/index.tsx: kind text belongs to both controls and prose",
    "tsp/index.tsx: kind seg belongs to both controls and chrome",
  ]);
});
