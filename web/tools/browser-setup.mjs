import { spawn } from "node:child_process";
import { createHash } from "node:crypto";
import { accessSync, constants, existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, renameSync, rmSync, statSync, writeFileSync } from "node:fs";
import { homedir } from "node:os";
import { delimiter, dirname, join, resolve } from "node:path";
import { setTimeout as delay } from "node:timers/promises";

export const chromiumFamilies = ["styles", "layout", "input", "recordings", "files"];
const families = [...chromiumFamilies, "stream-tips", "webkit", "today", "uploads"];

export function browserArgs(args, caller) {
  let family;
  if (args[0] === "--family") family = args.splice(0, 2)[1] ?? "(missing)";
  else if (families.includes(args[0]) || (args[0] && !/[\\/]/.test(args[0]) && !existsSync(resolve(caller, args[0])))) {
    family = args.shift();
  }
  if (family !== undefined && !families.includes(family)) {
    throw new Error(`Unknown browser family ${family}. Choose ${families.join(", ")}.`);
  }
  const address = args[0]?.includes("://") ? args.shift() : undefined;
  const [corpus, shots, ...kinds] = args;
  return { family, address, corpus: corpus && resolve(caller, corpus), shots: shots && resolve(caller, shots), kinds };
}

function executable(path) {
  try {
    accessSync(path, constants.X_OK);
    return statSync(path).isFile();
  } catch { return false; }
}

export function chromiumPath(expected, caller, env = process.env) {
  const onPath = name => env.PATH?.split(delimiter).map(dir => resolve(dir ? resolve(caller, dir) : caller, name)).find(executable);
  if (env.CHROMIUM) {
    const path = resolve(caller, env.CHROMIUM);
    const explicit = executable(path) ? path : !/[\\/]/.test(env.CHROMIUM) && onPath(env.CHROMIUM);
    if (explicit) return explicit;
    throw new Error(`Cannot run CHROMIUM=${env.CHROMIUM}. Set CHROMIUM to a Chromium executable.`);
  }
  const build = /[\\/]chromium-\d+[\\/]/.exec(expected);
  if (build) {
    const root = expected.slice(0, build.index) || dirname(expected);
    const binary = expected.slice(build.index + build[0].length);
    const roots = new Set([root]);
    if (!env.PLAYWRIGHT_BROWSERS_PATH) roots.add(join(env.HOME || homedir(), ".cache", "ms-playwright"));
    const paths = [...roots].flatMap(dir => (existsSync(dir) ? readdirSync(dir) : []).flatMap(name => {
      const version = /^chromium-(\d+)$/.exec(name);
      return version ? [{ path: join(dir, name, binary), version: Number(version[1]) }] : [];
    }));
    const latest = paths.sort((a, b) => b.version - a.version).find(({ path }) => executable(path));
    if (latest) return latest.path;
  }
  if (executable(expected)) return expected;
  const path = onPath("chromium");
  if (path) return path;
  throw new Error("Chromium not found. Set CHROMIUM to a Chromium executable.");
}

export async function openChromium(launch, setBrowser, stderr = console.warn) {
  const start = async () => {
    const browser = launch();
    setBrowser(browser);
    try { return await browser.page(); }
    catch (error) {
      await browser.close();
      throw new Error(`${error.message}\n${browser.diagnostics()}`, { cause: error });
    }
  };
  try { return await start(); }
  catch (error) {
    if (process.env.CHROMIUM_NO_SANDBOX !== undefined || !/no usable sandbox|running as root without --no-sandbox|failed to move to new namespace|suid sandbox helper binary.*configured correctly/i.test(error.message)) throw error;
    stderr("Chromium could not start its sandbox; retrying the local checks without it.");
    process.env.CHROMIUM_NO_SANDBOX = "1";
    return start();
  }
}

// Keep one atomically replaced cache file per repo. Materialize a private copy per run.
export async function browserCorpus(repo, cache, scratch, signal, log = console.log) {
  const dir = join(scratch, "corpus");
  mkdirSync(dir);
  const key = createHash("sha256");
  function identify(relative) {
    const path = join(repo, relative);
    const stat = statSync(path, { throwIfNoEntry: false });
    if (stat?.isDirectory()) {
      for (const entry of readdirSync(path).sort()) identify(join(relative, entry));
    } else if (stat?.isFile()) {
      key.update(JSON.stringify([relative, stat.mtimeMs, stat.size]));
    }
  }
  for (const path of ["src", "Cargo.toml", "Cargo.lock", "build.rs", ".cargo", ".config", "web/src", "web/fixtures", "web/registry.json"]) identify(path);
  const stamp = key.digest("hex");
  const file = join(cache, `browser-corpus-${createHash("sha256").update(repo).digest("hex")}.json`);
  let saved;
  try { saved = JSON.parse(readFileSync(file, "utf8")); }
  catch (error) { if (error.code !== "ENOENT" && !(error instanceof SyntaxError)) throw error; }
  if (saved?.stamp === stamp) {
    for (const [name, text] of Object.entries(saved.records)) writeFileSync(join(dir, name), text);
    return { dir, status: "Corpus: reused" };
  }

  log("Corpus: exporting SDK screens with cargo nextest");
  const start = performance.now();
  await exportCorpus(repo, dir, signal);
  const records = Object.fromEntries(readdirSync(dir).filter(name => name.endsWith(".jsonl")).map(name => [name, readFileSync(join(dir, name), "utf8")]));
  if (!Object.keys(records).length) throw new Error("Corpus export did not produce any recordings.");
  const stage = mkdtempSync(join(dirname(file), "browser-corpus-stage-"));
  try {
    const next = join(stage, "corpus.json");
    writeFileSync(next, JSON.stringify({ stamp, records }));
    renameSync(next, file);
  } finally { rmSync(stage, { recursive: true, force: true }); }
  return { dir, status: `Corpus: exported in ${((performance.now() - start) / 1000).toFixed(1)} s` };
}

async function exportCorpus(repo, dir, signal) {
  signal.throwIfAborted();
  const group = process.platform !== "win32";
  const cargo = spawn("cargo", ["nextest", "run", "--locked", "-E", "test(sdk_web_screen_corpus)"], {
    cwd: repo, detached: group, env: { ...process.env, COLLAB_WEB_SCREENS_DIR: dir }, stdio: ["ignore", "inherit", "inherit"],
  });
  const kill = name => {
    if (cargo.pid) {
      try { process.kill(group ? -cargo.pid : cargo.pid, name); }
      catch (error) { if (error.code !== "ESRCH") throw error; }
    }
  };
  let timeout;
  const stop = () => {
    kill("SIGTERM");
    timeout = delay(1000).then(() => kill("SIGKILL"));
  };
  signal.addEventListener("abort", stop, { once: true });
  try {
    const code = await new Promise((resolve, reject) => {
      cargo.once("error", reject);
      cargo.once("close", resolve);
    });
    signal.throwIfAborted();
    if (code !== 0) throw new Error(`Corpus export failed (cargo nextest exit ${code}).`);
  } finally {
    signal.removeEventListener("abort", stop);
    await timeout;
  }
}
