import type { ComponentPropsWithRef } from "react";
import { classes } from "../common";

export function ScrollJump({ children, className, ...props }: ComponentPropsWithRef<"button">) {
  return <button {...props} type="button" className={classes("cb-scroll-jump", className)}>
    {children}<span aria-hidden="true" className="cb-scroll-arrow">↓</span>
  </button>;
}
