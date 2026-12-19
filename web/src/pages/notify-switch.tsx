import { useEffect, useId, useRef, useState, useSyncExternalStore } from "react";
import { ownClick, type NodeView, type Renderer } from "../tsp/common";
import type { SystemNotices } from "./notify";

/** Help's switch works in the browser and does not send an action to collab. */
export function notifySwitch(notices: SystemNotices, enabled: () => void): Renderer {
  const subscribe = (changed: () => void) => {
    const stop = notices.subscribe(changed);
    const controller = new AbortController();
    const { signal } = controller;
    // Some browsers expose permission changes only when the person returns from site settings.
    window.addEventListener("focus", changed, { signal });
    document.addEventListener("visibilitychange", changed, { signal });
    void navigator.permissions?.query({ name: "notifications" }).then(status => {
      if (signal.aborted) return;
      status.addEventListener("change", changed, { signal });
      changed();
    }, () => {});
    return () => { stop(); controller.abort(); };
  };
  const snapshot = () => notices.unavailable ?? notices.on;
  function NotifySwitch({ attrs }: NodeView) {
    const status = useSyncExternalStore(subscribe, snapshot);
    const on = status === true;
    const disabled = typeof status === "string";
    const [failed, setFailed] = useState<string>();
    const reason = disabled ? status : !on && failed;
    const description = useId();
    const button = useRef<HTMLButtonElement>(null);
    useEffect(() => {
      // The surface defers returning focus to the program after the press that opens Help.
      const focus = setTimeout(() => button.current?.focus({ preventScroll: true }));
      return () => clearTimeout(focus);
    }, []);
    const press = () => {
      setFailed(undefined);
      if (on) notices.turnOff();
      else void notices.turnOn().then(why => {
        if (why && !notices.unavailable) setFailed(why);
        if (notices.on) enabled();
      });
    };
    return <div {...attrs} style={{ ...attrs.style, gridColumn: "1 / -1", flexWrap: "wrap", gap: "var(--theme-space-6)" }}>
      <button ref={button} type="button" role="switch" aria-checked={on} aria-describedby={reason ? description : undefined}
        disabled={disabled} className="cb-button cb-act" data-variant="quiet"
        onKeyDown={event => { if (event.key === "Enter" || event.key === " " || event.key === "Tab") event.stopPropagation(); }}
        onPointerUp={event => event.stopPropagation()}
        {...ownClick({ onClick: press })}>System notifications <span aria-hidden="true">· {on ? "On" : "Off"}</span></button>
      {reason && <span id={description} style={{ color: "var(--theme-muted)" }}>{reason}</span>}
    </div>;
  }
  return { props: [], View: NotifySwitch, ownClick: true };
}
