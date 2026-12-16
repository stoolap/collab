import type { CSSProperties } from "react";

/** A member's square (their initial on their colour), name and role. `colour` picks the theme's member colour by position. */
export function Member({ name, role, colour = 0, compact = false }: { name: string; role?: string; colour?: number; compact?: boolean }) {
  const style = { "--member": `var(--member-${colour})` } as CSSProperties;
  return (
    <span className="c-member" style={style}>
      <span className="c-member-av" aria-hidden="true">{[...name][0] ?? "?"}</span>
      {compact ? <span className="c-sr">{name}</span> : <span className="c-member-name">{name}</span>}
      {role && !compact ? <span className="c-member-role">{role}</span> : null}
    </span>
  );
}
