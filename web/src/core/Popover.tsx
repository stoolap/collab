import * as P from "@radix-ui/react-popover";
import type { ReactElement, ReactNode } from "react";

/**
 * Something that opens over the page from a button: Esc and a click outside close it, focus goes in and comes back.
 * `trigger` is the button (a Button). The open and close motion is in core.css.
 */
export function Popover({ trigger, label, children, open, onOpenChange }: { trigger: ReactElement; label: string; children: ReactNode; open?: boolean; onOpenChange?: (open: boolean) => void }) {
  return (
    <P.Root open={open} onOpenChange={onOpenChange}>
      <P.Trigger asChild>{trigger}</P.Trigger>
      <P.Portal>
        <P.Content className="c-pop c-root" aria-label={label} align="end">
          {children}
        </P.Content>
      </P.Portal>
    </P.Root>
  );
}
