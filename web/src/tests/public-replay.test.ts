import { expect, test } from "vitest";
import { checkPublicReplay } from "../../tools/public-replay";

const frame = (body: unknown) => JSON.stringify({ t: 0, dir: "out", verb: "f", body });

test("public replay checks identity fields and decoded text without printing the value", () => {
  expect(() => checkPublicReplay("demo.jsonl", frame({ member: "moss", text: "@reed approved task 1" }))).not.toThrow();
  for (const body of [
    { member: "sample-unknown" }, { project: "not-the-sample" }, { host: "demo-machine" },
    { title: "@unknown" }, { text: "demo@example.invalid" }, { text: "/tmp/collab-trial" },
    { url: "https://example.invalid/" }, { title: "ssh demo.internal" },
  ]) {
    expect(() => checkPublicReplay("demo.jsonl", frame(body))).toThrow(/^demo\.jsonl: public replay contains/);
  }
  for (const text of [String.raw`\u002fhome\u002fdemo`, String.raw`demo\u0040example.invalid`, String.raw`example\u002elocal`]) {
    expect(() => checkPublicReplay("demo.jsonl", `{"t":0,"dir":"out","verb":"f","body":{"text":"${text}"}}`))
      .toThrow(/^demo\.jsonl: public replay contains/);
  }
});

test("bundled files reject paths, emails, and private addresses, not local variables", () => {
  expect(() => checkPublicReplay("demo.js", `options.local();`)).not.toThrow();
  for (const snippet of [`"/home/demo"`, `"/Users/demo"`, `"/tmp/collab-demo"`, `"demo@example.invalid"`, `"http://demo.internal:9000"`]) {
    expect(() => checkPublicReplay("demo.js", snippet)).toThrow(/^demo\.js: public replay contains/);
  }
});

test("the public sample rejects test and error rows", () => {
  for (const body of [
    { spans: [{ t: "Sample failure", s: "error" }] },
    { status: "error" }, { text: "could not reach @moss" }, { text: "A unit test ran" },
  ]) {
    expect(() => checkPublicReplay("demo.jsonl", frame(body))).toThrow("a failed sample step");
  }
});
