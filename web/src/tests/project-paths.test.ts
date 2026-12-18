import { expect, test } from "vitest";
import { fileReferences, projectPath } from "../tsp/kinds/project-paths";

const root = "/work/paper kite";

test("only project paths resolve, with the first numeric suffix used as the line", () => {
  expect(projectPath(root, `${root}/src/app.rs:612:4`)).toEqual({ path: "src/app.rs", line: 612 });
  expect(projectPath(root, "./src/app.rs:12-17")).toEqual({ path: "src/app.rs", line: 12 });
  expect(projectPath(root, "docs/file name.md")).toEqual({ path: "docs/file name.md" });
  expect(projectPath("/", "/README.md")).toEqual({ path: "README.md" });
  for (const bad of ["/etc/passwd", `${root}-other/src/app.rs`, "../app.rs", "src/../app.rs", "src//app.rs", "src/.git/config",
    ".git/config", "//remote/path.rs", "https://host/src/app.rs", "C:\\repo\\app.rs", "x\u0000.rs", "app.rs:0", "app.rs:9999999999999999"]) {
    expect(projectPath(root, bad), bad).toBeUndefined();
  }
});

test("prose references keep their exact range and do not link pieces of URLs or emails", () => {
  const prose = "See (src/app.rs:12:4), README.md, and ./Makefile. Not https://host/src/app.rs or me@example.com.";
  expect(fileReferences(prose).map(({ at, value }) => prose.slice(at, at + value.length))).toEqual(["src/app.rs:12:4", "README.md", "./Makefile"]);
});

test("prose keeps times, ratios, versions and decimals as text", () => {
  const prose = "Saat 13:45, 2/3 test, v0.9.60 ve 1.5 ms. README.md ve src/app.rs:12.";
  expect(fileReferences(prose).map(({ value }) => value)).toEqual(["README.md", "src/app.rs:12"]);
  expect(projectPath(root, "2/3")).toEqual({ path: "2/3" });
  expect(projectPath(root, "1.5")).toEqual({ path: "1.5" });
});
