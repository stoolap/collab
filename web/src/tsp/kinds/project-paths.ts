export type ProjectPath = { path: string; line?: number };

export const fileLocation = /:(\d+)(?::\d+|(?:-\d*)?(?:,\d+(?:-\d*)?)*)$/;
const image = /\.(?:png|jpe?g|gif|webp)$/i;
export const isRasterFile = (path: string) => image.test(path);
export const projectName = (root: string) => root.replace(/[\\/]+$/, "").split(/[\\/]/).at(-1) || root;

function relativeToRoot(root: string, path: string) {
  if (path.startsWith("/")) {
    const prefix = `${root.replace(/\/+$/, "")}/`;
    return path.startsWith(prefix) ? path.slice(prefix.length) : undefined;
  }
  return path.startsWith("./") ? path.slice(2) : path;
}

/** Normalize only lexical spelling. The file provider checks the real path on open. */
export function projectPath(root: string, value: string): ProjectPath | undefined {
  const suffix = fileLocation.exec(value);
  const line = suffix ? Number(suffix[1]) : undefined;
  if (line !== undefined && (!Number.isSafeInteger(line) || line < 1)) return;
  const raw = suffix ? value.slice(0, suffix.index) : value;
  if (raw.startsWith("//") || raw.startsWith("~/") || /[:\\\0\r\n\t?#]/.test(raw)) return;
  const path = relativeToRoot(root, raw);
  if (!path || path.split("/").some(part => !part || part === "." || part === ".." || part === ".git")) return;
  return line === undefined ? { path } : { path, line };
}

const word = /[^\s<>"'`()[\]{},;!?]+/g;
const fileName = /\.[\p{L}\p{N}_+-]{1,20}$/u;
const numberLike = /^(?:[+-]?\d+(?:[./]\d+)*|v\d+(?:\.\d+)+)$/i;

export type ProjectEntries = { root: string; entries?: ReadonlySet<string> };

export function looksLikeFile(value: string, project?: ProjectEntries) {
  const suffix = fileLocation.exec(value);
  const path = suffix ? value.slice(0, suffix.index) : value;
  const bare = !path.includes("/");
  if (bare && (!project?.entries?.has(path) || (!suffix && !fileName.test(path)))) return false;
  if (!path || /[:@\\<>|*]/.test(path) || numberLike.test(path)) return false;
  if (bare || suffix || fileName.test(path)) return true;
  if (!project?.entries) return false;
  const relative = relativeToRoot(project.root, path);
  if (!relative) return false;
  const slash = relative.indexOf("/");
  return project.entries.has(slash < 0 ? relative : relative.slice(0, slash)) && !!projectPath(project.root, path);
}

/** Test whole tokens so URLs never split into file links. */
export function fileReferences(value: string, project?: ProjectEntries): { at: number; value: string }[] {
  const result: { at: number; value: string }[] = [];
  if (!/[./:]/.test(value)) return result;
  for (const match of value.matchAll(word)) {
    const token = match[0].replace(/[.:]+$/, "");
    if (!looksLikeFile(token, project)) continue;
    result.push({ at: match.index, value: token });
  }
  return result;
}
