import { createContext, useContext, useEffect, useLayoutEffect, useMemo, useState, type ReactNode } from "react";

// The one notice a surface shows at a time: `Toast` (chrome.tsx) puts its own here, and an open sheet holds them back.
type Notice = { token: symbol; body: ReactNode; important: boolean; remaining: number };
type NoticeApi = { show(notice: Notice): void; hide(token: symbol): void; cover(): () => void };
export const Notices = createContext<NoticeApi | null>(null);
const Visible = createContext<Notice | undefined>(undefined);

export function ToastProvider({ children }: { children: ReactNode }) {
  const [notice, setNotice] = useState<Notice>();
  const [covers, setCovers] = useState(0);
  const api = useMemo<NoticeApi>(() => ({
    show(next) { setNotice(old => old?.important && !next.important ? old : next); },
    hide(token) { setNotice(old => old?.token === token ? undefined : old); },
    cover() { setCovers(n => n + 1); return () => setCovers(n => n - 1); },
  }), []);
  return <Notices.Provider value={api}><Visible.Provider value={covers ? undefined : notice}>{children}</Visible.Provider></Notices.Provider>;
}

/** A sheet keeps notices and their actions waiting until it closes. */
export function useNoticeCover(active: boolean) {
  const api = useContext(Notices);
  useLayoutEffect(() => active ? api?.cover() : undefined, [active, api]);
}

export function ToastLayer() {
  const api = useContext(Notices);
  const notice = useContext(Visible);
  useEffect(() => {
    if (!api || !notice) return;
    const start = performance.now();
    const timeout = setTimeout(() => api.hide(notice.token), notice.remaining);
    return () => {
      clearTimeout(timeout);
      notice.remaining = Math.max(0, notice.remaining - (performance.now() - start));
    };
  }, [api, notice]);
  return <div className="sf-toast-layer">{notice?.body}</div>;
}
