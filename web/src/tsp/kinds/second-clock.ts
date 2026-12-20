import { useEffect, useState } from "react";

const clocks = new Set<(now: number) => void>();
let ticker: ReturnType<typeof setInterval> | undefined;

export function useSecondClock(live: boolean) {
  const [now, setNow] = useState(Date.now);
  useEffect(() => {
    if (!live) return;
    clocks.add(setNow);
    ticker ??= setInterval(() => {
      const at = Date.now();
      for (const tick of clocks) tick(at);
    }, 1000);
    return () => {
      clocks.delete(setNow);
      if (!clocks.size) {
        clearInterval(ticker);
        ticker = undefined;
      }
    };
  }, [live]);
  return now;
}
