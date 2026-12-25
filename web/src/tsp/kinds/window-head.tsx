import type { ComponentProps, ReactNode } from "react";
import { classes } from "../common";
import { Icon } from "./symbols";

export function WindowHead({ className, children }: { className: string; children: ReactNode }) {
  return <header className={classes("cb-window-head", className)}>{children}</header>;
}

export function WindowClose({ escape = true, ...props }: ComponentProps<"button"> & { escape?: boolean }) {
  return <button type="button" {...props} aria-label="Close" aria-keyshortcuts={escape ? "Escape" : undefined}
    data-tip={escape ? "Close  Esc" : "Close"}><Icon name="x" /></button>;
}
