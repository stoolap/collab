import type { CSSProperties } from "react";
import type { Renderer, NodeView } from "../tsp/common";

export function workingMark(logo: SVGSVGElement): Renderer {
  const centerX = 36, centerY = 34;
  const dots = Array.from(logo.querySelectorAll("circle")).slice(0, 13).map(circle => {
    const cx = Number(circle.getAttribute("cx"));
    const cy = Number(circle.getAttribute("cy"));
    const r = Number(circle.getAttribute("r")) * 1.3;
    const angle = Math.atan2(cy - centerY, cx - centerX) / (2 * Math.PI);
    const phase = Math.round(angle * 18);
    return { cx, cy, r, phase };
  });
  const reach = Math.max(...dots.map(({ cx, cy, r }) => Math.hypot(cx - centerX, cy - centerY) + r));
  const viewBox = `${centerX - reach} ${centerY - reach} ${2 * reach} ${2 * reach}`;
  const circles = dots.map(({ cx, cy, r, phase }, index) =>
    <circle key={index} cx={cx} cy={cy} r={r} style={{ "--mark-phase": (phase + 18) % 18 - 18 } as CSSProperties} />);

  return { props: ["quiet"], View: ({ attrs, node }: NodeView) =>
    <span {...attrs} aria-hidden="true" data-active={node.props.quiet === false ? "" : undefined}>
      <svg viewBox={viewBox} width={18} height={18} fill="currentColor">{circles}</svg>
    </span> };
}
