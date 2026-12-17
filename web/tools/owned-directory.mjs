import { fstatSync, lstatSync, rmSync } from "node:fs";
import { resolve } from "node:path";

// The launcher passes an open directory, not permission to delete an input path.
export function ownedCwd(fd, relative = ".") {
  let directory;
  try { directory = fstatSync(fd); }
  catch (error) { if (error.code === "EBADF") return; throw error; }
  if (!directory.isDirectory()) return;
  const path = resolve(relative);
  const sameDirectory = () => {
    const current = lstatSync(path, { throwIfNoEntry: false });
    return current?.dev === directory.dev && current.ino === directory.ino;
  };
  if (!sameDirectory()) return;
  return { path, remove() { if (sameDirectory()) rmSync(path, { recursive: true, force: true }); } };
}
