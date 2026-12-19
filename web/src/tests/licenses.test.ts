import { readdirSync, readFileSync } from "node:fs";
import { join } from "node:path";
import { expect, test } from "vitest";
import { licenses } from "../../tools/licenses";

test("the build's licenses.txt carries runtime and layout licenses only", () => {
  const text = licenses(process.cwd());
  expect(text).toMatch(/^@hugeicons\/core-free-icons 4\.5\.0 · MIT\n\nMIT License\n\nCopyright \(c\) 2025 Hugeicons/m);
  expect(text).not.toMatch(/^lucide /m);
  expect(text).toMatch(/^marked [\d.]+ · MIT/m);
  expect(text).toMatch(/^react [\d.]+ · MIT/m);
  expect(text).toMatch(/^react-dom [\d.]+ · MIT/m);
  expect(text).not.toContain("SIL OPEN FONT LICENSE");
  expect(text).toMatch(/Tern layout compatibility rules — Tern 0\.9\.59 \(121fc3e\)[\s\S]*Copyright \(c\) 2026 Stencil Labs, Inc\./);
  expect(text).not.toMatch(/@radix-ui|axe-core|jsdom|vitest/);
});

test("the Tern notice names every style sheet whose header says it comes from Tern", () => {
  const dir = join(process.cwd(), "src/tsp/kinds");
  const notice = readFileSync(join(process.cwd(), "src/tsp/TERN-LICENSE.txt"), "utf8").replace(/\s+/g, " ");
  const named = new Set(notice.match(/[\w-]+\.css/g));
  const headed = readdirSync(dir).filter((f) => f.endsWith(".css") && /^\/\*((?!\*\/)[^])*Tern 0\.9\.59/.test(readFileSync(join(dir, f), "utf8")));
  expect(headed.length).toBeGreaterThan(0);
  expect([...named].sort()).toEqual(headed.sort());
});
