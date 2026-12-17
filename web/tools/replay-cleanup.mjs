import { ownedCwd } from "./owned-directory.mjs";

const work = ownedCwd(7, "..");
process.once("exit", () => work?.remove());
// Node does not run exit hooks for a default signal exit.
for (const [signal, code] of [["SIGHUP", 129], ["SIGINT", 130], ["SIGTERM", 143]]) {
  process.on(signal, () => process.exit(code));
}
