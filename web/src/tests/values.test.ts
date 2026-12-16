import { readdirSync, readFileSync } from "node:fs";
import { resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { expect, test } from "vitest";
import { colours, contrast, cssVars, TEXT_ON, values } from "../core/values";
import { altValues } from "../screens/catalog/values-alt";

const core = fileURLToPath(new URL("../core/", import.meta.url));
const ROLES = Object.keys(values.themes["github-light"].roles).sort();

test("GitHub Light and Dark are the themes, each with every role as a colour", () => {
  expect(Object.keys(values.themes).sort()).toEqual(["github-dark", "github-light"]);
  for (const [id, t] of Object.entries(values.themes)) {
    expect(Object.keys(t.roles).sort(), id).toEqual(ROLES);
    for (const [role, c] of Object.entries(t.roles)) expect(c, `${id} ${role}`).toMatch(/^#[0-9a-f]{6}([0-9a-f]{2})?$/);
    expect(t.members.length, id).toBeGreaterThanOrEqual(4);
    expect(t.source, id).toMatch(/·/);
  }
});

test("every text role reaches WCAG AA (4.5:1) on every ground it is read on, in every theme", () => {
  const low: string[] = [];
  for (const [id, t] of Object.entries(values.themes)) {
    const c = colours(t, values.scale);
    for (const [fg, grounds] of Object.entries(TEXT_ON)) for (const g of grounds) {
      const r = contrast(c[fg], c[g]);
      if (r < 4.5) low.push(`${id}: ${fg} on ${g} ${r.toFixed(2)}`);
    }
  }
  expect(low).toEqual([]);
});

test("a theme with a missing role or an unreadable text colour fails the check", () => {
  const t = structuredClone(values.themes["github-light"]);
  t.roles.muted = "#b0b0b0";
  const c = colours(t, values.scale);
  expect(contrast(c.muted, c.bg)).toBeLessThan(4.5);
  delete (t.roles as Partial<typeof t.roles>).focus;
  expect(Object.keys(t.roles).sort()).not.toEqual(ROLES);
});

// The core and the frame: both draw with the values only
const frame = fileURLToPath(new URL("../screens/frame/", import.meta.url));
const sources = () =>
  [core, frame].flatMap((dir) => readdirSync(dir).filter((f) => f !== "values.ts" && f !== "sample.ts" && /\.(css|tsx?)$/.test(f)).map((f) => [f, readFileSync(resolve(dir, f), "utf8")] as const));

test("every variable the core and the frame read is set by the values, in both values files", () => {
  const used = new Set<string>();
  for (const [, text] of sources()) for (const m of text.matchAll(/var\((--[a-z0-9-]*[a-z0-9])\b(?!-\$)/g)) used.add(m[1]);
  used.delete("--member"); // set by Member from --member-N, the member's colour by position
  for (const v of [values, altValues]) for (const id of Object.keys(v.themes)) {
    const set = cssVars(v, id);
    expect([...used].filter((u) => !(u in set)), id).toEqual([]);
  }
});

test("outside values.ts the core and the frame write no colour, size, font or duration", () => {
  const banned = [
    [/#[0-9a-fA-F]{3,8}\b/, "a hex colour"],
    [/\b(rgb|hsl|oklch|lab)a?\(/, "a colour function"],
    [/(?<![\w-])\d*\.?\d+(px|rem|em|pt|ms|s)\b/, "a length or duration"],
    [/font-family\s*:(?!\s*var\()/, "a font"],
  ] as const;
  const breakpoints = new Set(Object.values(values.scale.breakpoint));
  const found: string[] = [];
  for (const [f, text] of sources()) {
    text.split("\n").forEach((line, i) => {
      let code = line.replace(/\/\*.*?\*\/|\/\/.*$/g, "");
      // @media and @container cannot read a variable: their widths must be the values' breakpoints
      const cond = /@(media|container)[^{]*/.exec(code);
      if (cond) {
        for (const w of cond[0].match(/\d*\.?\d+px/g) ?? []) if (!breakpoints.has(w)) found.push(`${f}:${i + 1} a width that is not a breakpoint: ${w}`);
        code = code.replace(cond[0], "");
      }
      for (const [re, what] of banned) if (re.test(code)) found.push(`${f}:${i + 1} ${what}: ${line.trim()}`);
    });
  }
  expect(found).toEqual([]);
});

test("the literal check finds what it should, and lets a breakpoint through", () => {
  const len = /(?<![\w-])\d*\.?\d+(px|rem|em|pt|ms|s)\b/;
  expect(len.test("padding: 4px")).toBe(true);
  expect(len.test("transition: opacity 120ms")).toBe(true);
  expect(len.test("padding: var(--space-1)")).toBe(false);
  expect(Object.values(values.scale.breakpoint)).toContain("759px");
});

test("the second values file changes the look without new variables", () => {
  const a = cssVars(values, "github-light"), b = cssVars(altValues, "github-light");
  expect(Object.keys(b).sort()).toEqual(Object.keys(a).sort());
  expect(b["--radius-card"]).not.toBe(a["--radius-card"]);
  expect(b["--font-sans"]).not.toBe(a["--font-sans"]);
});
