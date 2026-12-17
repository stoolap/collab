// @vitest-environment jsdom
import { cleanup, render, screen, within } from "@testing-library/react";
import { afterEach, expect, test } from "vitest";
import fixture from "../fixtures/kinds/tape-view.json";
import { Surface } from "./engine";
import { Tape } from "./tsp/tape";

afterEach(cleanup);

function mount(cursor?: number, laneId?: string) {
  const empty = { kinds: {}, roles: [] };
  const surface = new Surface("page", { ...empty, pending: empty });
  expect(surface.apply(1, [["add", fixture.id, "page", null, fixture]]).error).toBeUndefined();
  return render(<Tape node={surface.node(fixture.id)!} lookup={id => surface.node(id)} cursor={cursor} laneId={laneId} />);
}

test("shows lanes in protocol order, with open spans reaching the live edge", () => {
  const { container } = mount();
  const rows = within(screen.getByRole("list", { name: "Lanes" })).getAllByRole("listitem");
  expect(rows.map(row => row.dataset.lane)).toEqual(["agent", "job", "queued"]);
  expect(rows[0].textContent).toContain("18 tools · $0.12");
  expect(rows[1].textContent).toContain("1m 2s");
  const open = screen.getByTitle("Check navigation");
  expect(parseFloat(open.style.left)).toBeCloseTo(55 / 1.2);
  expect(parseFloat(open.style.left) + parseFloat(open.style.width)).toBeCloseTo(100);
  expect(container.querySelectorAll(".sf-tape-tick")).toHaveLength(2);
  expect(screen.getByText("Live")).toBeDefined();
  const commands = within(screen.getByRole("list", { name: "Commands" }));
  expect(commands.getAllByRole("listitem").map(item => item.textContent)).toEqual(["oknpm run lint×2", "runnpm run test"]);
});

test("the inspector shows the step at the cursor or the preceding step in a gap", () => {
  mount(140000, "job");
  const inspector = within(screen.getByRole("complementary", { name: "Moment inspector" }));
  expect(inspector.getByText("Review #1")).toBeDefined();
  expect(inspector.getByText("Prepare review")).toBeDefined();
  expect(inspector.queryByRole("list", { name: "Commands" })).toBeNull();
  cleanup();
  mount(155000, "job");
  expect(within(screen.getByRole("complementary")).getByText("Check layout at 360px").dataset.state).toBe("err");
});

test("a cursor before the first step does not select a future step", () => {
  mount(90000, "job");
  expect(screen.getByText("+0s")).toBeDefined();
  expect(within(screen.getByRole("complementary")).getByText("No step at this time")).toBeDefined();
});
