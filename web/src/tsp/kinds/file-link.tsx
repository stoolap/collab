import { createContext, memo, useContext, useMemo, type ReactNode, type RefObject } from "react";
import { classes } from "../common";
import type { ViewStore } from "../store";
import { projectPath, type ProjectEntries, type ProjectPath } from "./project-paths";

export type FileRequest = ProjectPath & { returnFocus?: HTMLElement; leaveForFolder?(): void };
/** Resolves to false if the viewer cannot accept this request or the user cancels it. */
export const FileLinks = createContext<(ProjectEntries & { open(request: FileRequest): Promise<boolean> }) | undefined>(undefined);
export const FileTreeNavigation = createContext<{
  store: ViewStore;
  reveal: RefObject<((path: string) => void) | undefined>;
  rememberEntries(entries: ProjectEntries): void;
} | undefined>(undefined);

export const FileLink = memo(function FileLink({ value, href, children, className }: {
  value: string; href?: boolean; children: ReactNode; className?: string;
}) {
  const files = useContext(FileLinks);
  const target = useMemo(() => {
    if (!files) return;
    let path = value;
    if (href) { try { path = decodeURIComponent(value); } catch { return; } }
    return projectPath(files.root, path);
  }, [files, value, href]);
  if (!target || !files) return href ? <span className={className} data-href={value} title={value}>{children}</span> : children;
  return <span className={classes("cb-link", "cb-file-link", href && "cb-prose-link", className)} role="link" tabIndex={0} title={value}
    onPointerDown={e => e.stopPropagation()} onPointerUp={e => e.stopPropagation()}
    onClick={e => { e.stopPropagation(); void files.open({ ...target, returnFocus: e.currentTarget }); }}
    onKeyDown={e => {
      if (e.key !== "Enter") return;
      e.stopPropagation(); e.preventDefault(); void files.open({ ...target, returnFocus: e.currentTarget });
    }}>{children}</span>;
});
