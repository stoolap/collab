import { useSyncExternalStore } from "react";
import { classes, ownClick, type NodeView, type Renderer } from "../tsp/common";
import { Icon } from "../tsp/kinds/symbols";
import { texts, type SystemNotices } from "./notify";

/**
 * The composer bar's switch for system notifications (role `collab.notify`). The page works it: collab sends no
 * action, and the browser asks for permission only inside this click.
 */
export function notifySwitch(notices: SystemNotices, say: (text: string) => void): Renderer {
  function NotifySwitch({ attrs, node }: NodeView) {
    const on = useSyncExternalStore(changed => notices.subscribe(changed), () => notices.on);
    const label = on ? texts.on : texts.off;
    const priority = typeof node.props.priority === "number" ? node.props.priority : undefined;
    const press = () => {
      if (on) notices.turnOff();
      else void notices.turnOn().then(why => { if (why) say(why); });
    };
    return <button type="button" {...attrs} className={classes(attrs.className, "sf-act")} data-priority={priority}
      aria-pressed={on} aria-label={label} title={label} {...ownClick({ onClick: press })}>
      <span className="sf-seg-ic"><Icon name="bell" /></span>
      <span className="sf-seg-t">{on ? "notifications on" : "notifications off"}</span>
    </button>;
  }
  return { props: ["text", "icon", "priority"], View: NotifySwitch, ownClick: true };
}
