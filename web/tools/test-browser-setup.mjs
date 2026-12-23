import assert from "node:assert/strict";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, utimesSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { setTimeout as delay } from "node:timers/promises";
import test from "node:test";
import { browserArgs, browserCorpus, chromiumPath, openChromium } from "./browser-setup.mjs";

function temp(t) {
  const root = mkdtempSync(join(tmpdir(), "browser-setup-test-"));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  return root;
}

test("short family and existing arguments resolve from the caller", t => {
  const root = temp(t);
  mkdirSync(join(root, "corpus"));
  assert.equal(browserArgs([], root).family, undefined);
  assert.equal(browserArgs(["input"], root).family, "input");
  assert.equal(browserArgs(["stream-tips"], root).family, "stream-tips");
  assert.equal(browserArgs(["corpus"], root).corpus, join(root, "corpus"));
  assert.deepEqual(browserArgs(["--family", "today", "http://127.0.0.1:3000", "corpus", "shots", "--poll"], root), {
    family: "today", address: "http://127.0.0.1:3000", corpus: join(root, "corpus"), shots: join(root, "shots"), kinds: ["--poll"],
  });
  assert.equal(browserArgs(["--family", "styles", ""], root).corpus, "");
  assert.throws(() => browserArgs(["unknown"], root), /Choose styles, layout, input, recordings, files, stream-tips, webkit, today/);
});

test("Chromium discovery orders build numbers and honors an explicit path", t => {
  const root = temp(t);
  const path = revision => join(root, `chromium-${revision}`, "chrome-linux64", "chrome");
  const env = { HOME: root, PATH: root };
  for (const revision of [9, 10, 11]) {
    mkdirSync(dirname(path(revision)), { recursive: true });
    writeFileSync(path(revision), "", { mode: revision === 11 ? 0o644 : 0o755 });
  }
  assert.equal(chromiumPath(path(9), root, env), path(10));
  assert.equal(chromiumPath(path(10), root, { ...env, CHROMIUM: "chromium-9/chrome-linux64/chrome" }), path(9));
  assert.throws(() => chromiumPath(path(10), root, { ...env, CHROMIUM: "missing" }), /Cannot run CHROMIUM=missing/);
  assert.throws(() => chromiumPath(join(root, "missing"), root, env), /Chromium not found\. Set CHROMIUM/);
});

test("Chromium retries sandbox startup once unless the caller set the flag", async t => {
  const original = process.env.CHROMIUM_NO_SANDBOX;
  t.after(() => {
    if (original === undefined) delete process.env.CHROMIUM_NO_SANDBOX;
    else process.env.CHROMIUM_NO_SANDBOX = original;
  });
  delete process.env.CHROMIUM_NO_SANDBOX;
  const flags = [];
  let closed = 0;
  function launch() {
    const flag = process.env.CHROMIUM_NO_SANDBOX;
    flags.push(flag);
    return { async page() { if (flag !== "1") throw new Error("CDP closed"); return "page"; },
      async close() { closed++; }, diagnostics: () => "No usable sandbox!" };
  }
  assert.equal(await openChromium(launch, () => {}, () => {}), "page");
  assert.deepEqual(flags, [undefined, "1"]);
  assert.equal(closed, 1);
  process.env.CHROMIUM_NO_SANDBOX = "0";
  await assert.rejects(openChromium(launch, () => {}), /No usable sandbox/);
  assert.deepEqual(flags, [undefined, "1", "0"]);
});

test("corpus caches successful exports and refreshes when an input changes", async t => {
  const root = temp(t);
  const input = join(root, "Cargo.toml");
  writeFileSync(input, "first");
  const calls = join(root, "calls");
  const cargo = join(root, "cargo");
  const envPath = process.env.PATH;
  process.env.PATH = `${root}:${envPath}`;
  t.after(() => { process.env.PATH = envPath; });
  writeFileSync(cargo, `#!/bin/sh\nprintf x >> calls\ncat Cargo.toml > "$COLLAB_WEB_SCREENS_DIR/scene.jsonl"\n`, { mode: 0o755 });
  const load = (signal = new AbortController().signal) => browserCorpus(root, root, mkdtempSync(join(root, "run-")), signal, () => {});
  const first = await load();
  assert.match(first.status, /exported/);
  const second = await load();
  assert.match(second.status, /reused/);
  assert.notEqual(first.dir, second.dir);
  assert.equal(readFileSync(join(second.dir, "scene.jsonl"), "utf8"), "first");
  assert.equal(readFileSync(calls, "utf8"), "x");
  writeFileSync(input, "second");
  utimesSync(input, new Date(), new Date(Date.now() + 1000));
  const refreshed = await load();
  assert.match(refreshed.status, /exported/);
  assert.equal(readFileSync(join(refreshed.dir, "scene.jsonl"), "utf8"), "second");
  assert.equal(readFileSync(calls, "utf8"), "xx");

  writeFileSync(input, "cancel");
  writeFileSync(cargo, `#!/bin/sh\ntouch started\nsleep 30\ntouch finished\n`, { mode: 0o755 });
  const stop = new AbortController();
  await assert.rejects(load(AbortSignal.abort()), { name: "AbortError" });
  assert.ok(!existsSync(join(root, "started")));
  const cancelled = assert.rejects(load(stop.signal), { name: "AbortError" });
  for (let i = 0; i < 100 && !existsSync(join(root, "started")); i++) await delay(10);
  stop.abort();
  await cancelled;
  assert.ok(existsSync(join(root, "started")) && !existsSync(join(root, "finished")));
});
