import { useId, useSyncExternalStore } from "react";
import { classes, localButton } from "../tsp/common";
import { Icon } from "../tsp/kinds/symbols";

const choices = {
  system: { label: "System", icon: "dark-mode" },
  light: { label: "Light", icon: "sun-03" },
  dark: { label: "Dark", icon: "moon-02" },
};

export function ThemeSwitch({ compact = false, theme = window.collabTheme }: { compact?: boolean; theme?: Window["collabTheme"] }) {
  const { subscribe, snapshot, advance } = theme;
  const { choice, next } = useSyncExternalStore(subscribe, snapshot);
  const { label, icon } = choices[choice];
  const tip = useId();
  return <button type="button" aria-label={`Theme: ${label}. Change to ${choices[next].label}.`}
    aria-describedby={tip} className={classes("cb-theme-switch", compact ? "cb-rail-head-item" : "cb-rail-item")}
    {...localButton(advance)}>
    <Icon name={icon} />
    {!compact && <><span className="cb-rail-label" aria-hidden="true">Theme</span><span className="cb-rail-value" aria-hidden="true">{label}</span></>}
    <span id={tip} className="cb-rail-tip" role="tooltip"><strong>Theme · {label}</strong></span>
  </button>;
}
