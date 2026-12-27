// The licences of every package the built page carries (the lock file's runtime packages), as one text file.
import { existsSync, readdirSync, readFileSync } from "node:fs";
import { join } from "node:path";

interface Lock { packages: Record<string, { version?: string; license?: string; dev?: boolean; optional?: boolean }> }

const RULE = "\n\n" + "-".repeat(72) + "\n\n";

export function licenses(root: string): string {
  return [...notices(root, (_, dev) => !dev), readFileSync(join(root, "src/tsp/TERN-LICENSE.txt"), "utf8").trim()].join(RULE) + "\n";
}

/** The licences of the packages (tools/console-xterm.ts) and the colour schemes in the desktop's terminal page. The Web page does not carry them. */
export function consoleLicenses(root: string): string {
  const schemes = readFileSync(join(root, "tools/console-schemes-licenses.txt"), "utf8").trim();
  return [...notices(root, (path) => path.startsWith("node_modules/@xterm/")), schemes].join(RULE) + "\n";
}

function notices(root: string, carried: (path: string, dev: boolean) => boolean): string[] {
  const lock = JSON.parse(readFileSync(join(root, "package-lock.json"), "utf8")) as Lock;
  const parts: string[] = [];
  for (const [path, p] of Object.entries(lock.packages)) {
    if (!path || !carried(path, p.dev ?? false)) continue;
    const dir = join(root, path);
    if (!existsSync(dir)) {
      if (p.optional) continue; // an optional package this machine did not install
      throw new Error(`licences: ${path} is in the lock file but not installed`);
    }
    const name = path.replace(/^.*node_modules\//, "");
    const file = readdirSync(dir).find((f) => /^(licen[cs]e|copying|ofl)(\.(md|txt))?$/i.test(f));
    const meta = JSON.parse(readFileSync(join(dir, "package.json"), "utf8")) as { license?: string };
    parts.push(`${name} ${p.version ?? ""} · ${meta.license ?? p.license ?? "no licence field"}\n\n${file ? readFileSync(join(dir, file), "utf8").trim() : "(no licence file in the package)"}`);
  }
  return parts;
}
