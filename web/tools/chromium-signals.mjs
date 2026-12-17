// CHROMIUM=/path/to/chrome node web/tools/chromium-signals.mjs (Linux)
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { once } from "node:events";
import { existsSync, mkdtempSync, readdirSync, readFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { setTimeout as delay } from "node:timers/promises";
import { fileURLToPath } from "node:url";
import { launchChromium, onInterrupt } from "./chromium.mjs";

if (process.argv[2] === "child") {
  const chromium = launchChromium();
  onInterrupt(chromium.close);
  const send = await chromium.page();
  const reply = await send("Runtime.evaluate", { expression: "'Geist ğüşöçıİĞŞ'", returnByValue: true });
  assert.equal(reply.result.value, "Geist ğüşöçıİĞŞ");
  console.log("ready");
} else {
  assert.equal(process.platform, "linux", "This check uses /proc");
  const dir = mkdtempSync(join(tmpdir(), "collab-chromium-signals-"));
  try {
    for (const [signal, code] of [["SIGKILL", null], ["SIGTERM", 143], ["SIGINT", 130], ["SIGHUP", 129]]) {
      const proc = spawn(process.execPath, [fileURLToPath(import.meta.url), "child"], {
        env: { ...process.env, TMPDIR: dir }, stdio: ["ignore", "pipe", "inherit"],
      });
      const exited = once(proc, "exit");
      try {
        const [ready] = await once(proc.stdout, "data", { signal: AbortSignal.timeout(20000) });
        assert.equal(String(ready).trim(), "ready");
        const [name] = readdirSync(dir).filter(name => name.startsWith("tsp-browser-"));
        const profile = join(dir, name);
        const args = `--user-data-dir=${profile}`;
        assert(usesProfile(args), "Chromium started with the private profile");
        const start = performance.now();
        proc.kill(signal);
        assert.deepEqual(await exited, [code, code === null ? signal : null]);
        while (usesProfile(args) && performance.now() - start < 2000) await delay(25);
        assert(!usesProfile(args), `${signal} left a Chromium process`);
        if (code !== null) assert(!existsSync(profile), `${signal} left the profile`);
        console.log(`${signal}: Chromium closed in ${Math.round(performance.now() - start)} ms`);
        rmSync(profile, { recursive: true, force: true, maxRetries: 8 });
      } finally {
        if (proc.exitCode === null && proc.signalCode === null) proc.kill("SIGKILL");
        await exited;
      }
    }
  } finally {
    rmSync(dir, { recursive: true, force: true, maxRetries: 8 });
  }
}

function usesProfile(arg) {
  return readdirSync("/proc").filter(name => /^\d+$/.test(name)).some(pid => {
    // Chromium can rewrite argv as one space-delimited string.
    try { return readFileSync(`/proc/${pid}/cmdline`, "utf8").includes(arg); }
    catch (error) {
      if (!["ENOENT", "ESRCH", "EACCES", "EPERM"].includes(error.code)) throw error;
      return false;
    }
  });
}
