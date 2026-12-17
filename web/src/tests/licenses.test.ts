import { readFileSync } from "node:fs";
import { expect, test } from "vitest";
import { licenses } from "../build/licenses";

test("the build's licences.txt carries Geist's OFL text and the Radix and marked licences", () => {
  const text = licenses(process.cwd());
  expect(text).toMatch(/@fontsource-variable\/geist 5\.3\.1 · OFL-1\.1/);
  expect(text).toMatch(/SIL OPEN FONT LICENSE/i);
  expect(text).toMatch(/@radix-ui\/react-popover [\d.]+ · MIT/);
  expect(text).toMatch(/\nmarked [\d.]+ · MIT/);
  expect(text).toMatch(/Tern layout compatibility rules — Tern 0\.9\.59 \(121fc3e\)[\s\S]*Copyright \(c\) 2026 Stencil Labs, Inc\./);
  expect(text).not.toMatch(/axe-core|jsdom|vitest/); // test tools do not ship
});

test("Geist's files cover the Turkish letters ğ ş ı İ ç ö ü", () => {
  // fontsource splits Geist by unicode-range; the subsets the page loads must cover each letter
  const css = readFileSync(new URL(import.meta.resolve("@fontsource-variable/geist")), "utf8") + readFileSync(new URL(import.meta.resolve("@fontsource-variable/geist-mono")), "utf8");
  const ranges = [...css.matchAll(/unicode-range:\s*([^;]+);/g)].flatMap((m) => m[1].split(",").map((r) => r.trim().replace(/^U\+/i, "")));
  const covered = (cp: number) => ranges.some((r) => {
    const [a, b = a] = r.split("-");
    return cp >= parseInt(a, 16) && cp <= parseInt(b, 16);
  });
  for (const ch of "ğşıİçöüĞŞÇÖÜ") expect(covered(ch.codePointAt(0)!), ch).toBe(true);
});
