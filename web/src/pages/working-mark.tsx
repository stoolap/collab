import { useEffect, useRef } from "react";
import type { Renderer, NodeView } from "../tsp/common";

const phaseCount = 18;
const phaseMs = 1300 / phaseCount;

export function workingMark(logo: SVGSVGElement): Renderer {
  const centerX = 36, centerY = 34;
  const dots = Array.from(logo.querySelectorAll("circle")).slice(0, 13).map(circle => {
    const cx = Number(circle.getAttribute("cx"));
    const cy = Number(circle.getAttribute("cy"));
    const r = Number(circle.getAttribute("r")) * 1.3;
    const angle = Math.atan2(cy - centerY, cx - centerX) / (2 * Math.PI);
    const phase = Math.round(angle * phaseCount);
    return { cx, cy, r, phase };
  });
  const reach = Math.max(...dots.map(({ cx, cy, r }) => Math.hypot(cx - centerX, cy - centerY) + r));
  const viewBox = `${centerX - reach} ${centerY - reach} ${2 * reach} ${2 * reach}`;
  const circles = dots.map(({ cx, cy, r }, index) => <circle key={index} cx={cx} cy={cy} r={r} />);
  const light = Array.from({ length: phaseCount }, (_, step) => dots.map(({ phase }) =>
    (Math.max(20, 100 - 8 * ((step - phase + phaseCount) % phaseCount)) / 100).toString()));

  function View({ attrs, node }: NodeView) {
    const active = node.props.quiet === false;
    const svg = useRef<SVGSVGElement>(null);
    useEffect(() => {
      const el = svg.current;
      const doc = el?.ownerDocument, win = doc?.defaultView;
      if (!active || !el || !doc || !win) return;
      const motion = win.matchMedia("(prefers-reduced-motion: reduce)");
      const elements = Array.from(el.children);
      let step = 0, timer: number | undefined, previous: string[] | undefined;
      // Stepped CSS opacity still asks for a main frame at every refresh.
      const tick = () => {
        const opacity = light[step];
        for (let i = 0; i < elements.length; i++) {
          if (opacity[i] !== previous?.[i]) elements[i].setAttribute("fill-opacity", opacity[i]);
        }
        previous = opacity;
        step = (step + 1) % phaseCount;
      };
      const stop = () => {
        win.clearInterval(timer);
        timer = undefined;
        previous = undefined;
        for (const dot of elements) dot.removeAttribute("fill-opacity");
      };
      const sync = () => {
        if (motion.matches || doc.hidden) stop();
        else if (timer === undefined) {
          tick();
          timer = win.setInterval(tick, phaseMs);
        }
      };
      sync();
      motion.addEventListener("change", sync);
      doc.addEventListener("visibilitychange", sync);
      return () => {
        stop();
        motion.removeEventListener("change", sync);
        doc.removeEventListener("visibilitychange", sync);
      };
    }, [active]);
    return <span {...attrs} aria-hidden="true" data-active={active ? "" : undefined}>
      <svg ref={svg} viewBox={viewBox} width={18} height={18} fill="currentColor">{circles}</svg>
    </span>;
  }
  return { props: ["quiet"], View };
}
