import { useId, useState, useSyncExternalStore } from "react";
import { classes, localButton, type Renderers } from "../tsp/common";
import { Icon } from "../tsp/kinds/symbols";
import type { SystemNotices } from "./notify";

// Old recordings used a local notification slot in the Help body.
export const legacyNotifyRoles = { "collab.notify": { props: [], View: () => null } } satisfies Renderers;

/** The bell changes browser state without sending an action to Collab. A page of the desktop app has none. */
export function notifySwitch(notices: SystemNotices, enabled: () => void) {
  if (notices.native) return undefined;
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
  return function NotifySwitch({ compact = false }: { compact?: boolean }) {
    const status = useSyncExternalStore(subscribe, snapshot);
    const on = status === true;
    const disabled = typeof status === "string";
    const [failed, setFailed] = useState<string>();
    const reason = disabled ? status : !on ? failed : undefined;
    const description = useId();
    const state = on ? "On" : "Off";
    const press = () => {
      if (disabled) return;
      setFailed(undefined);
      if (on) notices.turnOff();
      else void notices.turnOn().then(why => {
        if (why) setFailed(why);
        if (notices.on) enabled();
      });
    };
    return <button type="button" role="switch" aria-label="System notifications" aria-checked={on}
      aria-describedby={description} aria-disabled={disabled || undefined}
      className={classes("cb-notify-switch", compact ? "cb-rail-head-item" : "cb-rail-item")} {...localButton(press)}
      onBlur={() => setFailed(undefined)}>
      <Icon name={on ? "bell" : "bell-off"} />
      {!compact && <><span className="cb-rail-label" aria-hidden="true">Notifications</span><span className="cb-rail-value" aria-hidden="true">{state}</span></>}
      <span id={description} className="cb-rail-tip" role="tooltip" data-notify-failed={!!failed && !on || undefined}>
        <strong>System notifications · {state}</strong>
        {reason && <span className="cb-rail-tip-detail">{reason}</span>}
      </span>
    </button>;
  };
}
