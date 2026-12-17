// CHROMIUM=/path/to/chrome node tests/web-lifecycle.mjs /path/to/collab (Linux)
import assert from "node:assert/strict";
import { spawn, spawnSync } from "node:child_process";
import { once } from "node:events";
import { existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, readlinkSync, rmSync, utimesSync, writeFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { setTimeout as delay } from "node:timers/promises";

assert.equal(process.platform, "linux", "This check uses /proc");
assert(process.argv[2], "Pass the Collab executable.");
const collab = resolve(process.argv[2]);
const web = resolve(import.meta.dirname, "../web");
const scratch = mkdtempSync("/tmp/cwl-"); // Tern uses Unix socket paths inside this directory.
const children = [];
const pause = "process.stdin.resume()";

function start(cmd, args, options) {
  const proc = spawn(cmd, args, { stdio: ["pipe", "pipe", "inherit"], ...options });
  const exited = once(proc, "exit");
  const child = { proc, exited, out: "" };
  proc.stdout.on("data", data => { child.out = (child.out + data).slice(-65536); });
  children.push(child);
  return child;
}

async function until(label, check, timeout = 30000) {
  const end = performance.now() + timeout;
  do {
    const value = await check();
    if (value) return value;
    await delay(20);
  } while (performance.now() < end);
  assert.fail(`${label}\n${children.map(child => child.out).join("\n")}`);
}

function procValue(read, path) {
  try { return read(path, "utf8"); }
  catch (error) {
    if (["ENOENT", "ESRCH", "EACCES", "EPERM"].includes(error.code)) return "";
    throw error;
  }
}

const cwd = pid => procValue(readlinkSync, `/proc/${pid}/cwd`);
const cmdline = pid => procValue(readFileSync, `/proc/${pid}/cmdline`);
const pids = () => readdirSync("/proc").filter(name => /^\d+$/.test(name));
const listening = async url => {
  try {
    const response = await fetch(url, { signal: AbortSignal.timeout(500) });
    await response.body?.cancel();
    return true;
  } catch { return false; }
};
const hasChromium = profile => pids().some(pid => cmdline(pid).includes(`--user-data-dir=${profile}`));

async function pruneNextRun(env = process.env) {
  const probe = start("sh", ["-ec", ". ./deps.sh"], { cwd: web, env });
  assert.deepEqual(await probe.exited, [0, null]);
}

async function browserDeath() {
  const browser = start("sh", ["browser.sh"], { cwd: web });
  const url = await until("Vite started", () => browser.out.match(/Vite: (http:\/\/127\.0\.0\.1:\d+)/)?.[1]);
  const run = dirname(cwd(browser.proc.pid));
  assert.match(run, /\/run\.v2\.[A-Za-z0-9]{8}$/);
  const profile = await until("Chromium started", () => readdirSync(run).map(name => join(run, name))
    .find(path => path.includes("/tsp-browser-") && hasChromium(path)));
  const probe = join(profile, "private-probe");
  writeFileSync(probe, "private Chromium profile");
  assert.equal((await fetch(`${url}/@fs${probe}`)).status, 403, "Vite cannot serve the profile");
  assert(browser.proc.kill("SIGKILL"));
  assert.deepEqual(await browser.exited, [null, "SIGKILL"]);
  await until("Vite and Chromium exited", async () => !hasChromium(profile) && !await listening(url), 5000);
  assert(existsSync(run));
  await pruneNextRun();
  assert(!existsSync(run), "the next launch pruned the dead browser's workspace and profile");
}

async function inheritedLease() {
  const shell = start("sh", ["-ec", '. ./deps.sh; node_modules/.bin/vite --host 127.0.0.1 --port 0 & echo "Vite PID: $!"; wait'], { cwd: web });
  const pid = Number(await until("Vite PID", () => shell.out.match(/Vite PID: (\d+)/)?.[1]));
  const work = cwd(pid), run = dirname(work);
  const ownedVite = () => cwd(pid) === work && cmdline(pid).includes("node_modules/.bin/vite");
  try {
    await until("Vite inherited descriptor 6", () => ownedVite() && procValue(readlinkSync, `/proc/${pid}/fd/6`) === run);
    assert(shell.proc.kill("SIGKILL"));
    assert.deepEqual(await shell.exited, [null, "SIGKILL"]);
    await pruneNextRun();
    assert(ownedVite() && existsSync(run), "the orphaned Vite lease still protects its run");
  } finally {
    if (ownedVite()) process.kill(pid, "SIGKILL");
    await until("owned Vite exited", () => !ownedVite(), 5000);
  }
  await pruneNextRun();
  assert(!existsSync(run));
}

async function replayDeath() {
  const groups = [];
  async function launch() {
    const launcher = start("sh", ["replay.sh"], {
      cwd: web, detached: true, env: { ...process.env, BROWSER: "none", NO_COLOR: "1" },
    });
    groups.push(launcher.proc.pid);
    const url = await until("Replay inspector started", () =>
      launcher.out.match(/Local:\s+(http:\/\/127\.0\.0\.1:\d+\/)/)?.[1], 120000);
    const run = dirname(cwd(launcher.proc.pid));
    assert.match(run, /\/run\.v2\.[A-Za-z0-9]{8}$/);
    assert.equal((await fetch(`${url}framework.html?corpus`)).status, 200);
    const index = await (await fetch(`${url}corpus/index.json`)).json();
    assert(index.includes("activity.jsonl"), "the inspector serves the exported corpus");
    return { ...launcher, url, run };
  }
  try {
    const killed = await launch(), survivor = await launch();
    assert(killed.proc.kill("SIGKILL"));
    assert.deepEqual(await killed.exited, [null, "SIGKILL"]);
    await until("Replay listener stopped after SIGKILL", async () => !await listening(killed.url), 5000);
    assert(existsSync(killed.run));
    await pruneNextRun();
    assert(!existsSync(killed.run));
    assert(existsSync(survivor.run) && await listening(survivor.url), "the second inspector is undisturbed");
    assert(survivor.proc.kill("SIGTERM"));
    assert.deepEqual(await survivor.exited, [143, null]);
    assert(!existsSync(survivor.run) && !await listening(survivor.url));
  } finally {
    // Kill a regression's orphan too. Both groups belong to this fixture.
    for (const pid of groups) {
      try { process.kill(-pid, "SIGKILL"); }
      catch (error) { if (error.code !== "ESRCH") throw error; }
    }
  }
}

async function legacyRuns() {
  const cache = join(scratch, "legacy");
  mkdirSync(cache);
  const make = name => {
    const path = join(cache, `run.${name}`);
    mkdirSync(path);
    return path;
  };
  const [idle, occupied, opened, young] = ["idle0000", "occupied", "open0000", "young000"].map(make);
  const file = join(opened, "held");
  writeFileSync(file, "held");
  const old = new Date(Date.now() - 61 * 60000);
  for (const path of [idle, occupied, opened]) utimesSync(path, old, old);
  const inCwd = start(process.execPath, ["-e", pause], { cwd: occupied });
  const onFile = start(process.execPath, ["-e", `require('node:fs').openSync(process.argv[1]); console.log('ready'); ${pause}`, file]);
  await until("legacy fixture processes started", () => cwd(inCwd.proc.pid) === occupied && onFile.out.includes("ready"));
  const prune = () => assert.equal(spawnSync("perl", [join(web, "tools/prune-runs.pl"), cache]).status, 0);
  prune();
  assert(!existsSync(idle));
  assert(existsSync(occupied) && existsSync(file) && existsSync(young));
  inCwd.proc.stdin.end();
  onFile.proc.stdin.end();
  await Promise.all([inCwd.exited, onFile.exited]);
  prune();
  assert(!existsSync(occupied) && !existsSync(opened) && existsSync(young));
}

async function liveDeath() {
  const live = async mode => {
    const home = join(scratch, mode);
    mkdirSync(home);
    const test = start(process.execPath, [join(import.meta.dirname, "web-live.mjs"), collab], {
      env: { ...process.env, TMPDIR: home, COLLAB_WEB_TEST_AUTO: "1" },
    });
    const name = await until("live test workspace", () => readdirSync(home).find(name => name.startsWith("collab-live-e2e-")));
    const dir = join(home, name);
    const processes = () => pids().filter(pid => (cwd(pid).replace(/ \(deleted\)$/, "") === dir && cmdline(pid).includes("web-live-guard.mjs\0")) ||
      procValue(readFileSync, `/proc/${pid}/environ`).split("\0").includes(`COLLAB_WEB_TEST_OWNER=${dir}`));
    await until("automatic build waiting at gate", () => existsSync(join(dir, "build-started")) &&
      processes().some(pid => cmdline(pid).startsWith("sh\0web/build.sh\0")), 90000);
    return { ...test, dir, processes };
  };
  const [waiting, building] = await Promise.all([live("waiting"), live("building")]);
  const kill = async test => {
    const build = test.processes().find(pid => cmdline(pid).startsWith("sh\0web/build.sh\0"));
    const archive = dirname(cmdline(build).split("\0")[2]);
    const work = procValue(readFileSync, `/proc/${build}/environ`).split("\0")
      .find(entry => entry.startsWith("COLLAB_WEB_BUILD_WORK="))?.split("=")[1];
    assert(work && existsSync(work) && existsSync(archive));
    assert(test.proc.kill("SIGKILL"));
    await until("live test, fixture and descendants gone", () => !existsSync(test.dir) && test.processes().length === 0, 5000);
    assert(!existsSync(work) && !existsSync(archive), "Collab removed its archive and work directories");
  };
  assert(!existsSync(join(waiting.dir, "build-release")));
  await kill(waiting);
  assert(existsSync(building.dir) && building.processes().length > 0, "the second live test is undisturbed");
  writeFileSync(join(building.dir, "build-release"), "");
  await until("real build is running Vite", () => building.processes().some(pid => cmdline(pid).includes("/.bin/vite\0build\0")), 5000);
  await kill(building);
}

try {
  await legacyRuns();
  const supplied = join(scratch, "supplied");
  mkdirSync(supplied);
  writeFileSync(join(supplied, "keep"), "caller-owned");
  await pruneNextRun({ ...process.env, COLLAB_WEB_BUILD_WORK: supplied });
  assert.equal(readFileSync(join(supplied, "keep"), "utf8"), "caller-owned");
  await browserDeath();
  await inheritedLease();
  await replayDeath();
  await liveDeath();
  console.log("Web lifecycle: live leases, old live directories, Chromium, Vite, replay and Collab builds verified after SIGKILL.");
} finally {
  for (const { proc } of children) if (proc.exitCode === null && proc.signalCode === null) proc.kill("SIGKILL");
  await Promise.all(children.map(child => child.exited));
  rmSync(scratch, { recursive: true, force: true });
}
