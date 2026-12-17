import { expect, test } from "vitest";
import { licenses } from "../../tools/licenses";

test("the build's licenses.txt carries runtime and layout licenses only", () => {
  const text = licenses(process.cwd());
  expect(text).toMatch(/^lucide [\d.]+ · ISC\n\nISC License[\s\S]*Cole Bemis/m);
  expect(text).toMatch(/^marked [\d.]+ · MIT/m);
  expect(text).toMatch(/^react [\d.]+ · MIT/m);
  expect(text).toMatch(/^react-dom [\d.]+ · MIT/m);
  for (const name of ["geist", "geist-mono"]) {
    expect(text).toContain(`@fontsource-variable/${name} 5.3.1 · OFL-1.1`);
  }
  expect(text.match(/SIL OPEN FONT LICENSE/g)).toHaveLength(2);
  expect(text).toMatch(/Tern layout compatibility rules — Tern 0\.9\.59 \(121fc3e\)[\s\S]*Copyright \(c\) 2026 Stencil Labs, Inc\./);
  expect(text).not.toMatch(/@radix-ui|axe-core|jsdom|vitest/);
});
