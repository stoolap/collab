import { expect, test } from "vitest";
import { fileReferences, looksLikeFile, projectPath } from "../tsp/kinds/project-paths";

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
  const project = { root, entries: new Set(["Makefile", "README.md"]) };
  expect(fileReferences(prose, project).map(({ at, value }) => prose.slice(at, at + value.length))).toEqual(["src/app.rs:12:4", "README.md", "./Makefile"]);
});

test("prose keeps times, ratios, versions and decimals as text", () => {
  const prose = "Saat 13:45, 2/3 test, v0.9.60 ve 1.5 ms. README.md ve src/app.rs:12.";
  expect(fileReferences(prose, { root, entries: new Set(["README.md"]) }).map(({ value }) => value)).toEqual(["README.md", "src/app.rs:12"]);
  expect(projectPath(root, "2/3")).toEqual({ path: "2/3" });
  expect(projectPath(root, "1.5")).toEqual({ path: "1.5" });
});

test("word pairs and branch names are plain text in prose and inline code", () => {
  const pairs = ["önce/sonra", "and/or", "light/dark", "açık/koyu", "Web/Tern", "istek/girdi", "origin/main", "collab/maple"];
  const project = { root, entries: new Set(["src", "web"]) };
  expect(fileReferences(pairs.join(" "), project)).toEqual([]);
  for (const pair of pairs) expect(looksLikeFile(pair, project), pair).toBe(false);
});

test("extensionless paths with a slash need a known first part", () => {
  const project = { root, entries: new Set(["src", "web"]) };
  const files = ["src/rules.rs", "web/src/tsp/kinds/chat.css:124", "./web/package.json", "src/tui:20"];
  const folders = ["src/tui/tsp", "./src/tui/tsp"];
  const prose = [...files, ...folders].join(" ");
  expect(fileReferences(prose, { root }).map(part => part.value)).toEqual(files);
  expect(fileReferences(prose, project).map(part => part.value)).toEqual([...files, ...folders]);
  for (const file of [...files, `${root}/src/rules.rs`]) expect(looksLikeFile(file, { root }), file).toBe(true);
  expect(looksLikeFile(`${root}/src/tui/tsp`, project)).toBe(true);
  expect(looksLikeFile("src/../outside", project)).toBe(false);
  expect(looksLikeFile("/outside/src/tui/tsp", project)).toBe(false);
});

test("a bare name needs a file hint and an exact root listing match", () => {
  const names = ["v.s", "e.g", "i.e", "vb.dir", "Node.js", "chat.css"];
  const files = ["AGENTS.md", "Cargo.toml", "AGENTS.md:12"];
  const project = { root, entries: new Set(["AGENTS.md", "Cargo.toml"]) };
  expect(fileReferences([...names, ...files].join(", "), project).map(part => part.value)).toEqual(files);
  expect(fileReferences(files.join(" "), { root })).toEqual([]);
  for (const value of names) expect(looksLikeFile(value, project), value).toBe(false);
  for (const value of files) expect(looksLikeFile(value, project), value).toBe(true);
});

test("a period elsewhere in prose does not turn ordinary words into links", () => {
  const project = { root, entries: new Set(["tests", "release"]) };
  for (const prose of ["Run tests before release.", "Run tests before release"]) {
    expect(fileReferences(prose, project)).toEqual([]);
  }
  expect(looksLikeFile("tests", project)).toBe(false);
  expect(fileReferences("Open ./tests.", project).map(part => part.value)).toEqual(["./tests"]);
});
