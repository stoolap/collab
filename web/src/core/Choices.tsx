import * as Radio from "@radix-ui/react-radio-group";
import { useId, type ReactNode } from "react";

export interface Choice {
  value: string;
  label: ReactNode;
  detail?: ReactNode;
  disabled?: boolean;
}

/** One answer out of a few (a poll, a question). Arrow keys move between them; Radix keeps it a radio group. */
export function Choices({ label, choices, value, onValueChange, disabled }: { label: string; choices: Choice[]; value?: string; onValueChange?: (value: string) => void; disabled?: boolean }) {
  const id = useId();
  return (
    <div>
      <div className="c-choices-label" id={id}>{label}</div>
      <Radio.Root className="c-choices" aria-labelledby={id} value={value} onValueChange={onValueChange} disabled={disabled}>
        {choices.map((c) => (
          <Radio.Item key={c.value} className="c-choice" value={c.value} disabled={c.disabled}>
            <span className="c-choice-ring" aria-hidden="true">
              <Radio.Indicator className="c-choice-dot" />
            </span>
            <span>
              {c.label}
              {c.detail ? <span className="c-choice-detail">{c.detail}</span> : null}
            </span>
          </Radio.Item>
        ))}
      </Radio.Root>
    </div>
  );
}
