// Line icons on a 16-unit grid, drawn in the text's colour; their size is the values' icon mark.
const PATHS = {
  check: "M3.5 8.5l3 3 6-7",
  clock: "M8 2.5a5.5 5.5 0 1 0 0 11a5.5 5.5 0 1 0 0-11M8 5v3.2l2 1.3",
  plan: "M4 2.5h8v11H4zM6 6h4M6 8.5h4M6 11h2",
  lock: "M4.5 7.5h7v6h-7zM6 7.5V5.5a2 2 0 0 1 4 0v2",
  left: "M10 3.5L5.5 8l4.5 4.5",
  right: "M6 3.5L10.5 8 6 12.5",
  x: "M4 4l8 8M12 4l-8 8",
  menu: "M2.5 4h11M2.5 8h11M2.5 12h11",
  look: "M8 2.5a5.5 5.5 0 1 0 0 11c1 0 1.2-.8.8-1.5-.5-.9.1-1.8 1.1-1.8h1.4a2.2 2.2 0 0 0 2.2-2.2c0-3-2.5-5.5-5.5-5.5M5 7.5h.01M7 5h.01M10 5.5h.01",
} as const;

export type IconName = keyof typeof PATHS;

/** An icon; with a label it is read out, without one it is hidden from a screen reader. */
export function Icon({ name, label }: { name: IconName; label?: string }) {
  return (
    <svg className="f-i" viewBox="0 0 16 16" role={label ? "img" : undefined} aria-label={label} aria-hidden={label ? undefined : true}>
      <path d={PATHS[name]} />
    </svg>
  );
}
