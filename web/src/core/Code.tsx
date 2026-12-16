/** A block of code or command output, as written. It scrolls sideways and takes focus so a keyboard can scroll it; with a label it is a named region. */
export function Code({ code, label }: { code: string; label?: string }) {
  return (
    <pre className="c-code" tabIndex={0} role={label ? "region" : undefined} aria-label={label}>
      {label ? <span className="c-code-label">{label}</span> : null}
      <code>{code}</code>
    </pre>
  );
}
