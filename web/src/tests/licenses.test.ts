import { expect, test } from "vitest";
import { licenses } from "../../tools/licenses";

test("the build's licenses.txt carries runtime and layout licenses only", () => {
  const text = licenses(process.cwd());
  expect(text).toMatch(/^marked [\d.]+ · MIT/m);
  expect(text).toMatch(/^react [\d.]+ · MIT/m);
  expect(text).toMatch(/^react-dom [\d.]+ · MIT/m);
  expect(text).toMatch(/Tern layout compatibility rules — Tern 0\.9\.59 \(121fc3e\)[\s\S]*Copyright \(c\) 2026 Stencil Labs, Inc\./);
  expect(text).not.toMatch(/@fontsource|@radix-ui|axe-core|jsdom|vitest/);
});
