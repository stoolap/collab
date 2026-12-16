import type { ReactNode } from "react";

export interface RowProps {
  title: ReactNode;
  /** Before the title: a number, an icon. */
  lead?: ReactNode;
  /** The line under the title: left and right. */
  meta?: ReactNode;
  metaEnd?: ReactNode;
  selected?: boolean;
  disabled?: boolean;
  onSelect?: () => void;
  /** The catalog draws a state the pointer would give ("hover"). */
  force?: "hover";
}

/** A row in a list that opens or filters something. Pressed while it is the one shown. */
export function Row({ title, lead, meta, metaEnd, selected = false, disabled, onSelect, force }: RowProps) {
  return (
    <button type="button" className="c-row" aria-pressed={selected} disabled={disabled} onClick={onSelect} data-force={force}>
      <span className="c-row-top">
        {lead}
        <span className="c-row-title">{title}</span>
      </span>
      {meta || metaEnd ? (
        <span className="c-row-meta">
          <span>{meta}</span>
          {metaEnd}
        </span>
      ) : null}
    </button>
  );
}
