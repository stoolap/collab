// @vitest-environment jsdom
import { act, render } from "@testing-library/react";
import { useRef } from "react";
import { expect, test, vi } from "vitest";
import { useRailWidth } from "../tsp/kinds/rail";

test("the native rail opens only when the page docks its expanded rail", () => {
  let width = 1000;
  let measure: () => void = () => {};
  const clientWidth = vi.spyOn(HTMLElement.prototype, "clientWidth", "get").mockImplementation(() => width);
  const native = vi.fn();
  vi.stubGlobal("collabMacRail", native);
  vi.stubGlobal("ResizeObserver", class { constructor(run: () => void) { measure = run; } observe() {} disconnect() {} });
  const key = "fixture-rail";
  localStorage.setItem(key, "open");
  function Fixture() {
    const surface = useRef<HTMLDivElement>(null);
    const rail = useRailWidth(surface, key);
    return <div ref={surface} style={{ padding: 0, "--cb-reader-column": "600px" } as React.CSSProperties}>{rail.width}</div>;
  }
  try {
    const view = render(<Fixture />);
    expect(view.container.textContent).toBe("232");
    const resize = (px: number) => act(() => { width = px; measure(); });
    resize(700);
    expect(view.container.textContent).toBe("48");
    resize(620);
    expect(view.container.textContent).toBe("0");
    resize(1000);
    view.unmount();
    expect(native.mock.calls).toEqual([[true], [false], [true], [false]]);
  } finally {
    localStorage.removeItem(key);
    clientWidth.mockRestore();
    vi.unstubAllGlobals();
  }
});
