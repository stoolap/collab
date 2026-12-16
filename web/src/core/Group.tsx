import * as Collapsible from "@radix-ui/react-collapsible";
import type { ReactNode } from "react";

/** A run of things folded under one line ("5 tool calls"). Radix gives the button its expanded state and keys. */
export function Group({ summary, count, defaultOpen = false, children }: { summary: ReactNode; count?: ReactNode; defaultOpen?: boolean; children: ReactNode }) {
  return (
    <Collapsible.Root className="c-group" defaultOpen={defaultOpen}>
      <Collapsible.Trigger className="c-group-trigger">
        <svg className="c-group-chevron" viewBox="0 0 16 16" aria-hidden="true"><path d="M6 4l4 4-4 4" fill="none" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" strokeLinejoin="round" /></svg>
        <span>{summary}</span>
        {count != null ? <span className="c-group-count">{count}</span> : null}
      </Collapsible.Trigger>
      <Collapsible.Content className="c-group-body">{children}</Collapsible.Content>
    </Collapsible.Root>
  );
}
