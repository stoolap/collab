export type ProjectPath = { path: string; line?: number };

export const fileLocation = /:(\d+)(?::\d+|(?:-\d*)?(?:,\d+(?:-\d*)?)*)$/;
const image = /\.(?:png|jpe?g|gif|webp)$/i;
export const isRasterFile = (path: string) => image.test(path);
export const projectName = (root: string) => root.replace(/[\\/]+$/, "").split(/[\\/]/).at(-1) || root;

/** Normalize only lexical spelling. The file provider checks the real path on open. */
export function projectPath(root: string, value: string): ProjectPath | undefined {
  const suffix = fileLocation.exec(value);
  const line = suffix ? Number(suffix[1]) : undefined;
  if (line !== undefined && (!Number.isSafeInteger(line) || line < 1)) return;
  let path = suffix ? value.slice(0, suffix.index) : value;
  if (path.startsWith("//") || path.startsWith("~/") || /[:\\\0\r\n\t?#]/.test(path)) return;
  if (path.startsWith("/")) {
    const prefix = `${root.replace(/\/+$/, "")}/`;
    if (!path.startsWith(prefix)) return;
    path = path.slice(prefix.length);
  } else if (path.startsWith("./")) path = path.slice(2);
  if (path.split("/").some(part => !part || part === "." || part === ".." || part === ".git")) return;
  return line === undefined ? { path } : { path, line };
}

const word = /[^\s<>"'`()[\]{},;!?]+/g;
const fileName = /\.[\p{L}\p{N}_+-]{1,20}$/u;
const numberLike = /^(?:[+-]?\d+(?:[./]\d+)*|v\d+(?:\.\d+)+)$/i;

export function looksLikeFile(value: string) {
  const suffix = fileLocation.exec(value);
  const path = suffix ? value.slice(0, suffix.index) : value;
  return !!path && !/[:@\\<>|*]/.test(path) && (path.includes("/") || fileName.test(path) || !!suffix) && !numberLike.test(path);
}

/** In prose, require a path separator, extension, or line suffix. A whole token is tested so that URLs never split into file links. */
export function fileReferences(value: string): { at: number; value: string }[] {
  const result: { at: number; value: string }[] = [];
  if (!/[./:]/.test(value)) return result;
  for (const match of value.matchAll(word)) {
    const token = match[0].replace(/[.:]+$/, "");
    if (!looksLikeFile(token)) continue;
    result.push({ at: match.index, value: token });
  }
  return result;
}
