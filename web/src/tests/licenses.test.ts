import { expect, test } from "vitest";
import { licenses } from "../../tools/licenses";

test("the build's licenses.txt carries runtime and layout licenses only", () => {
  const text = licenses(process.cwd());
  expect(text).toMatch(/^lucide [\d.]+ · ISC\n\nISC License[\s\S]*Cole Bemis/m);
  expect(text).toMatch(/^marked [\d.]+ · MIT/m);
  expect(text).toMatch(/^react [\d.]+ · MIT/m);
  expect(text).toMatch(/^react-dom [\d.]+ · MIT/m);
  expect(text).not.toContain("SIL OPEN FONT LICENSE");
  expect(text).toMatch(/Tern layout compatibility rules — Tern 0\.9\.59 \(121fc3e\)[\s\S]*Copyright \(c\) 2026 Stencil Labs, Inc\./);
  expect(text).not.toMatch(/@radix-ui|axe-core|jsdom|vitest/);
});
