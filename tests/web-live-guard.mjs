// The live test owns the only writer. EOF also arrives if the test takes SIGKILL.
import assert from "node:assert/strict";
import { existsSync, readdirSync, readFileSync } from "node:fs";
import { setTimeout as delay } from "node:timers/promises";
import { ownedCwd } from "../web/tools/owned-directory.mjs";

const fixture = ownedCwd(3);
assert(fixture, "The live test must pass its open fixture directory.");
const dir = fixture.path;
const owner = `COLLAB_WEB_TEST_OWNER=${dir}`;
const workKey = "COLLAB_WEB_BUILD_WORK=";
const knownGone = error => ["ENOENT", "ESRCH", "EACCES", "EPERM"].includes(error.code);

function endOwnedProcesses(buildWork) {
  let found = false;
  for (const pid of readdirSync("/proc")) {
    if (!/^\d+$/.test(pid)) continue;
    try {
      // A PID can be reused. Verify the private fixture's marker before signaling.
      const env = readFileSync(`/proc/${pid}/environ`, "utf8").split("\0");
      if (!env.includes(owner)) continue;
      if (buildWork) {
        const work = env.find(entry => entry.startsWith(workKey));
        if (!work) continue;
        buildWork.add(work.slice(workKey.length));
      }
      process.kill(Number(pid), "SIGKILL");
      found = true;
    } catch (error) {
      if (!knownGone(error)) throw error;
    }
  }
  return found;
}

for await (const _ of process.stdin) { /* Wait for EOF. */ }
// Stop builds first. Give Collab time to remove the build directories it owns.
const buildWork = new Set();
endOwnedProcesses(buildWork);
const buildDeadline = performance.now() + 500;
while ([...buildWork].some(path => existsSync(path)) && performance.now() < buildDeadline) await delay(25);

const until = performance.now() + 2500;
let quiet = 0;
do {
  quiet = endOwnedProcesses() ? 0 : quiet + 1;
  if (quiet >= 2) break;
  await delay(50);
} while (performance.now() < until);
if (quiet < 2) throw new Error(`Live test processes remain: ${dir}`);
fixture.remove();
