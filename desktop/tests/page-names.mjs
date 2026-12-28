import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { readdirSync, readFileSync } from "node:fs";
import { createRequire } from "node:module";
import { test } from "node:test";

// desktop/check.sh runs this in the leased Web dependency directory.
const require = createRequire(`${process.cwd()}/package.json`);
const { parse } = require("parse5");
const postcss = require("postcss");
const ts = require("typescript");
const pages = new URL("../pages/", import.meta.url);
const read = path => readFileSync(new URL(path, pages), "utf8");
const sourceFiles = extension => Object.fromEntries(readdirSync(pages)
  .filter(name => name.endsWith(extension)).map(name => [name, read(name)]));

function markup(html) {
  const ids = new Set(), classes = new Set();
  function walk(node) {
    for (const { name, value } of node.attrs ?? []) {
      if (name === "id") ids.add(value);
      if (name === "class") for (const part of value.split(/\s+/)) classes.add(part);
    }
    for (const child of node.childNodes ?? []) walk(child);
    if (node.content) walk(node.content);
  }
  walk(parse(html));
  return { ids, classes };
}

function selectorNames(selector) {
  // A dot or hash inside an attribute's value is not a class or ID selector.
  return selector.replace(/\[(?:[^\]"']|"[^"]*"|'[^']*')*\]/g, "")
    .matchAll(/([.#])(-?[_a-zA-Z][\w-]*)/g);
}

function scriptNames(file, script) {
  const reads = [], classes = new Set(), computed = [];
  const tree = ts.createSourceFile(file, script, ts.ScriptTarget.Latest, true, ts.ScriptKind.JS);
  function name(value, take) {
    if (value && ts.isStringLiteralLike(value)) take(value.text);
    else computed.push(`${file}: nonliteral name ${value?.getText(tree) ?? "(missing)"}`);
  }
  function addClasses(text) {
    for (const part of text.split(/\s+/)) classes.add(part);
  }
  function walk(node) {
    if (ts.isBinaryExpression(node) && node.operatorToken.kind === ts.SyntaxKind.EqualsToken
      && ts.isPropertyAccessExpression(node.left) && node.left.name.text === "className") {
      // projects.js sets this parameter in node(); the call sites below provide its names.
      if (file !== "projects.js" || node.right.getText(tree) !== "className") name(node.right, addClasses);
    }
    if (ts.isCallExpression(node)) {
      const arg = node.arguments[0], expr = node.expression;
      if (ts.isPropertyAccessExpression(expr)) {
        const method = expr.name.text;
        if (method === "getElementById") {
          // The projects.js helper is checked at its call sites.
          if (file !== "projects.js" || arg?.getText(tree) !== "id") name(arg, text => reads.push(["#", text]));
        } else if (["querySelector", "querySelectorAll", "matches", "closest"].includes(method)) {
          name(arg, text => { for (const [, prefix, value] of selectorNames(text)) reads.push([prefix, value]); });
        } else if (method === "getElementsByClassName") {
          name(arg, text => { for (const part of text.trim().split(/\s+/)) reads.push([".", part]); });
        } else if (method === "setAttribute" && arg && ts.isStringLiteralLike(arg) && arg.text === "class") {
          name(node.arguments[1], addClasses);
        } else if (ts.isPropertyAccessExpression(expr.expression) && expr.expression.name.text === "classList") {
          if (["add", "replace", "toggle"].includes(method)) {
            for (const value of method === "add" ? node.arguments : method === "replace" ? node.arguments.slice(1) : [arg]) name(value, addClasses);
          }
          if (["contains", "remove", "replace", "toggle"].includes(method)) {
            for (const value of method === "remove" ? node.arguments : [arg]) name(value, text => reads.push([".", text]));
          }
        }
      } else if (file === "projects.js" && ts.isIdentifier(expr)) {
        if (expr.text === "node") name(node.arguments[1], addClasses);
        if (expr.text === "element") name(arg, text => reads.push(["#", text]));
      }
    }
    ts.forEachChild(node, walk);
  }
  walk(tree);
  return { reads, classes, computed };
}

function issues(html, scripts, styles, theme, sharedEditorClass, terminal = "") {
  const standAlone = new Map(Object.entries(html).map(([file, text]) => [file, markup(text)]));
  const pages = [...standAlone.values()];
  const allMarkup = {
    ids: new Set(pages.flatMap(page => [...page.ids])),
    classes: new Set(pages.flatMap(page => [...page.classes])),
  };
  const classes = new Set(allMarkup.classes);
  const themeTokens = new Set();
  postcss.parse(theme).walkDecls(/^--theme-/, decl => { themeTokens.add(decl.prop); });
  const invalid = [];

  for (const [file, text] of Object.entries(scripts)) {
    const found = scriptNames(file, text);
    for (const name of found.classes) classes.add(name);
    invalid.push(...found.computed);
    const page = standAlone.get(file.replace(/\.js$/, ".html")) ?? allMarkup;
    for (const [prefix, name] of found.reads) {
      // edit-menu.js runs on the shared Web scene; view.tsx supplies its key box.
      if (file === "edit-menu.js" && prefix === "." && name === "cb-ime" && sharedEditorClass) continue;
      // xterm.js makes the parts of the terminal.
      if (file === "console.js" && prefix === "." && terminal.includes(name)) continue;
      const available = prefix === "#" ? page.ids : page.classes;
      if (!available.has(name)) invalid.push(`${file}: no HTML element for ${prefix}${name}`);
    }
  }
  for (const [file, text] of Object.entries(styles)) {
    const css = postcss.parse(text, { from: file });
    css.walkRules(rule => {
      for (const [, prefix, name] of selectorNames(rule.selector)) {
        // xterm.js makes the parts of the terminal.
        if (file === "console.css" && prefix === "." && terminal.includes(name)) continue;
        if (prefix === "." && !classes.has(name)) invalid.push(`${file}: unused class .${name}`);
      }
    });
    css.walkDecls(decl => {
      for (const [, name] of decl.value.matchAll(/\bvar\(\s*(--theme-[\w-]+)/g)) {
        if (!themeTokens.has(name)) invalid.push(`${file}: unknown theme token ${name}`);
      }
    });
  }
  return [...new Set(invalid)];
}

test("Open Folder has the weight of Open Address beside it", () => {
  const { document } = new (require("jsdom").JSDOM)(read("projects.html")).window;
  const fonts = button => {
    const found = [];
    for (const file of ["shell.css", "projects.css"]) postcss.parse(read(file)).walkDecls(/^font(-weight)?$/, decl => {
      if (decl.parent.type === "rule" && button.matches(decl.parent.selector)) found.push(`${decl.prop}: ${decl.value}`);
    });
    return found;
  };
  const beside = fonts(document.querySelector("#open-address"));
  assert.deepEqual(beside, ["font: inherit"]);
  assert.deepEqual(fonts(document.querySelector("button.open-folder")), beside);
});

test("each ready terminal scheme has a storable name, 22 colours and a licence notice", async () => {
  const { NAMES, paint } = await import("../pages/console-schemes.js");
  const notices = read("../../web/tools/console-schemes-licenses.txt").split("\n\n");
  const nameLimit = Number(read("../src/console/settings.rs").match(/const NAME: usize = (\d+);/)[1]);
  const ready = NAMES.slice(3);
  const rows = new Map();
  for (const name of ready) {
    assert.ok(name && Buffer.byteLength(name) <= nameLimit && !/\p{Cc}/u.test(name), name);
    const style = new Map();
    paint({ style: { removeProperty: key => style.delete(key), setProperty: (key, value) => style.set(key, value) } }, name);
    style.delete("--console-hit-now-text");
    const colours = [...style.values()];
    assert.equal(colours.length, 22, name);
    assert.ok(colours.every(colour => /^#[a-f0-9]{6}$/i.test(colour)), name);
    assert.ok(notices.some(part => part.split(" (https://")[0].split(", ").includes(name) && part.includes("\n")), name);
    rows.set(name, colours);
  }
  const existing = ["Catppuccin Latte", "Catppuccin Mocha", "Dracula", "Nord", "One Half Dark", "One Half Light", "Rosé Pine", "Rosé Pine Dawn", "Solarized Dark", "Solarized Light"];
  const preserved = Object.fromEntries(existing.map(name => [name, rows.get(name)]));
  assert.equal(createHash("sha256").update(JSON.stringify(preserved)).digest("hex"), "ed7742b861c378556c78b435a452781560a8f72e755ee0d99dbab1f9e8c2ce47");
});

test("each ready colour scheme is in the group of its background, in the order of the alphabet", async () => {
  const { NAMES, OWN, groups } = await import("../pages/console-schemes.js");
  const { Dark, Light } = groups();
  assert.deepEqual(OWN, ["Collab", "Collab Light", "Collab Dark"]);
  assert.deepEqual([...OWN, ...Dark, ...Light].sort(), [...NAMES].sort());
  for (const names of [Dark, Light]) assert.deepEqual(names, [...names].sort(new Intl.Collator("en").compare));
  // A saved choice keeps its name. The names do not decide the group: some have neither word.
  for (const name of ["Catppuccin Mocha", "Dracula", "Nord", "One Half Dark", "Rosé Pine", "Solarized Dark"]) assert.ok(Dark.includes(name), name);
  for (const name of ["Catppuccin Latte", "One Half Light", "Rosé Pine Dawn", "Solarized Light"]) assert.ok(Light.includes(name), name);
});

test("the current hit of Find has the text that reads on the yellow of its scheme", async () => {
  const { groups, paint, textOn } = await import("../pages/console-schemes.js");
  assert.equal(textOn("4d2d00"), "white");
  for (const name of Object.values(groups()).flat()) {
    const style = new Map();
    paint({ style: { setProperty: (key, value) => style.set(key, value), removeProperty: key => style.delete(key) } }, name);
    assert.equal(style.get("--console-hit-now-text"), textOn(style.get("--console-3").slice(1)), name);
    if (["Dracula", "Nord", "Solarized Dark", "Solarized Light"].includes(name)) assert.equal(style.get("--console-hit-now-text"), "black", name);
  }
});

test("desktop styles and scripts use names that the pages define", () => {
  const theme = read("../../web/src/tsp/theme.css");
  const editor = read("../../web/src/tsp/view.tsx");
  const pages = sourceFiles(".html");
  for (const page of ['tabs.html', 'tab-tip.html']) pages[page] = pages[page].replace('<!-- tab-tip -->', pages['tab-tip-fragment.html']);
  delete pages['tab-tip-fragment.html'];
  assert.deepEqual(issues(pages, sourceFiles(".js"), sourceFiles(".css"), theme,
    /\bclassName=["']cb-ime["']/.test(editor), readFileSync(require.resolve("@xterm/xterm"), "utf8")), []);

  // Exercise each failure path without editing a product page.
  assert.deepEqual(issues({ "test.html": '<p id="present" class="present"></p>' },
    { "test.js": 'document.getElementById("gone"); document.querySelector(".missing");' },
    { "test.css": '.unused { color: var(--theme-missing); }' }, "", false), [
    "test.js: no HTML element for #gone",
    "test.js: no HTML element for .missing",
    "test.css: unused class .unused",
    "test.css: unknown theme token --theme-missing",
  ]);
});
