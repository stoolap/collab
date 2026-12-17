import { useEffect, useState } from "react";

const copyLabel = { copied: "Copied", failed: "Copy failed" } as const;
const COPY_SHOWN_MS = 1500;

export function useClipboard() {
  const [copy, setCopy] = useState<keyof typeof copyLabel>();
  useEffect(() => {
    if (!copy) return;
    const timer = setTimeout(() => setCopy(undefined), COPY_SHOWN_MS);
    return () => clearTimeout(timer);
  }, [copy]);
  const write = (source: string) => {
    const done = navigator.clipboard?.writeText(source);
    if (!done) return setCopy("failed");
    done.then(() => setCopy("copied"), () => setCopy("failed"));
  };
  return { copy, label: copy && copyLabel[copy], write };
}
