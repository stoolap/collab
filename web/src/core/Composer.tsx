import { useId, type KeyboardEvent, type ReactNode } from "react";
import { Button } from "./Button";

export interface ComposerProps {
  value: string;
  onChange: (value: string) => void;
  onSend: (value: string) => void;
  placeholder?: string;
  /** Who it goes to, above the text. */
  to?: ReactNode;
  /** Sending: the text stays, Send waits. */
  busy?: boolean;
  disabled?: boolean;
  /** Why the last send failed; the text stays. */
  error?: string;
  label?: string;
}

/** The message box. Enter sends, Shift+Enter starts a new line; a key that composes a letter never sends. */
export function Composer({ value, onChange, onSend, placeholder, to, busy = false, disabled = false, error, label = "Message" }: ComposerProps) {
  const errId = useId();
  const send = () => { if (!busy && !disabled && value.trim()) onSend(value); };
  const onKeyDown = (ev: KeyboardEvent<HTMLTextAreaElement>) => {
    if (ev.key !== "Enter" || ev.shiftKey || ev.nativeEvent.isComposing) return;
    ev.preventDefault();
    send();
  };
  return (
    <form className="c-composer" data-error={error ? true : undefined} onSubmit={(ev) => { ev.preventDefault(); send(); }}>
      {to ? <div className="c-composer-to">{to}</div> : null}
      <div className="c-composer-field">
        <textarea
          rows={1}
          value={value}
          placeholder={placeholder}
          aria-label={label}
          aria-invalid={error ? true : undefined}
          aria-describedby={error ? errId : undefined}
          disabled={disabled}
          onChange={(ev) => onChange(ev.target.value)}
          onKeyDown={onKeyDown}
        />
        <Button type="submit" variant="primary" className="c-composer-send" busy={busy} disabled={disabled || !value.trim()}>Send</Button>
      </div>
      {error ? <div className="c-composer-error" id={errId} role="alert">{error}</div> : null}
    </form>
  );
}
