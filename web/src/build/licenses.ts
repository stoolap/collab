// The licences of every package the built page carries (the lock file's runtime packages), as one text file.
import { existsSync, readdirSync, readFileSync } from "node:fs";
import { join } from "node:path";

interface Lock { packages: Record<string, { version?: string; license?: string; dev?: boolean; optional?: boolean }> }

export function licenses(root: string): string {
  const lock = JSON.parse(readFileSync(join(root, "package-lock.json"), "utf8")) as Lock;
  const parts: string[] = [];
  for (const [path, p] of Object.entries(lock.packages)) {
    if (!path || p.dev) continue;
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
  parts.push(readFileSync(join(root, "src/tsp/TERN-LICENSE.txt"), "utf8").trim());
  return parts.join("\n\n" + "-".repeat(72) + "\n\n") + "\n";
}
