import type { ButtonHTMLAttributes, MouseEvent } from "react";

export interface ButtonProps extends ButtonHTMLAttributes<HTMLButtonElement> {
  variant?: "default" | "primary" | "quiet";
  size?: "normal" | "small";
  /** Working on the last press: stays focusable, ignores presses until done. */
  busy?: boolean;
}

export function Button({ variant = "default", size = "normal", busy = false, className, onClick, type = "button", children, ...rest }: ButtonProps) {
  return (
    <button
      {...rest}
      type={type}
      className={className ? `c-btn ${className}` : "c-btn"}
      data-variant={variant}
      data-size={size}
      aria-busy={busy || undefined}
      aria-disabled={busy || undefined}
      onClick={(ev: MouseEvent<HTMLButtonElement>) => { if (busy) ev.preventDefault(); else onClick?.(ev); }}
    >
      <span className="c-btn-label">{children}</span>
    </button>
  );
}
