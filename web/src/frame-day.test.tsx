// @vitest-environment jsdom
import { readFileSync } from "node:fs";
import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeAll, beforeEach, expect, test, vi } from "vitest";
import registry from "../registry.json";
import { parseRecording } from "./link";
import { DayFrame } from "./screens/frame/DayFrame";

const messages = [...parseRecording(readFileSync("fixtures/paper-kite.jsonl", "utf8"))];

// jsdom lays nothing out: matchMedia answers from a width the test sets
let width = 1440;
const lists = new Set<() => void>();
const setWidth = (w: number) => act(() => { width = w; lists.forEach((f) => f()); });
beforeAll(() => {
  window.matchMedia = ((q: string) => {
    const max = Number(/max-width:\s*(\d+)px/.exec(q)?.[1] ?? Infinity);
    return {
      get matches() { return width <= max; },
      media: q,
      addEventListener: (_: string, f: () => void) => lists.add(f),
      removeEventListener: (_: string, f: () => void) => lists.delete(f),
    };
  }) as unknown as typeof window.matchMedia;
  globalThis.ResizeObserver ??= class { observe() {} unobserve() {} disconnect() {} } as unknown as typeof ResizeObserver;
});
beforeEach(() => {
  width = 1440;
  vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "performance", "Date"] });
  // Testing Library waits a timer tick after each event; it advances fake timers only when it finds `jest`
  (globalThis as { jest?: unknown }).jest = { advanceTimersByTime: (ms: number) => vi.advanceTimersByTime(ms) };
});
afterEach(() => {
  cleanup();
  vi.useRealTimers();
  delete (globalThis as { jest?: unknown }).jest;
});

/** The day from its start; `to(s)` plays it to that second of the recording. */
function day() {
  const view = render(<DayFrame registry={registry} messages={messages} theme="github-light" onTheme={() => {}} />);
  // no delay between events: the recording's clock moves only by `to`
  const user = userEvent.setup({ delay: null });
  let now = 0;
  const to = (s: number) => act(() => { vi.advanceTimersByTime(s * 1000 - now); now = s * 1000; });
  return { view, user, to };
}
const waits = () => within(screen.getByRole("group", { name: "What waits for you" }));
const waitsSay = () => waits().getAllByRole("button").map((b) => b.textContent);
const desk = () => within(screen.getByRole("complementary", { name: "Decision desk" }));
const sent = () => screen.getByRole("group", { name: "Replay of the Paper Kite day" }).querySelector(".f-sent")?.textContent;
const crew = () => within(screen.getByRole("list", { name: "Members" }));

test("at 80 s the members, what waits, the tasks and the desk all come from the recording", async () => {
  const { user, to } = day();
  to(80);
  expect(crew().getByText("asks you").closest("li")?.textContent).toContain("cedar");
  expect(crew().queryByText("stopped")).toBeNull();
  expect(waitsSay()).toEqual([
    "Plan Verify the offline queue without changing it",
    "Permission fixture-check demo/fixtures/queue.json",
    "Review Preview the saved reportSample",
  ]);
  const tasks = within(screen.getByRole("region", { name: "Tasks" }));
  expect(tasks.getAllByRole("button").map((b) => b.textContent)).toEqual([
    expect.stringContaining("#43Preview the saved report"),
    expect.stringContaining("#42Verify the offline queue"),
    expect.stringContaining("#41Keep the export headers stable"),
  ]);
  expect(screen.queryByText("merged collab/cedar into main")).toBeNull();

  await user.click(waits().getByRole("button", { name: /^Permission/ }));
  expect(desk().getByRole("heading", { level: 2 }).textContent).toBe("fixture-check demo/fixtures/queue.json");
  expect(desk().getByText("2 of 3 waiting")).toBeTruthy();
  await user.click(desk().getByRole("button", { name: "Allow" }));
  expect(sent()).toBe("Sent 1: dock.ask28 · allow");
  // the answer stays on the desk and closes the card; what waits no longer counts it
  expect(desk().getByText("Sent: Allow")).toBeTruthy();
  expect((desk().getByRole("button", { name: "Allow" }) as HTMLButtonElement).disabled).toBe(true);
  expect(waitsSay()).toEqual(["Plan Verify the offline queue without changing it", "Review Preview the saved reportSample"]);
});

test("a decision sent stays closed, saying what was sent, while frames go on; the recording's close takes it away", async () => {
  const { user, to } = day();
  to(20);
  const plan = () => screen.getByLabelText("The group's talk").querySelector<HTMLElement>('[data-node="main.13.plan.approve13"]')!;
  await user.click(within(plan()).getByRole("button", { name: "Approve" }));
  expect(sent()).toBe("Sent 1: main.13.plan.approve13 · allow");
  to(70);
  // fifty seconds of frames later: TspStore's own lock opened on the next of them, the draft's did not
  expect((within(plan()).getByRole("button", { name: "Approve" }) as HTMLButtonElement).disabled).toBe(true);
  expect(within(plan()).getByText("Sent: Approve")).toBeTruthy();
  expect(waitsSay().some((s) => s?.startsWith("Plan"))).toBe(false);
});

test("the permission on the desk closes in the recording: the desk keeps it, says so and turns its buttons off", async () => {
  const { user, to } = day();
  to(80);
  await user.click(waits().getByRole("button", { name: /^Permission/ }));
  await user.click(desk().getByRole("button", { name: "Allow" }));
  to(87);
  expect(desk().getByRole("heading", { level: 2 }).textContent).toBe("fixture-check demo/fixtures/queue.json");
  expect(desk().getByText(/Closed in the recording/)).toBeTruthy();
  expect(desk().getByText("Sent: Allow")).toBeTruthy();
  for (const name of ["Allow", "Deny"]) expect((desk().getByRole("button", { name }) as HTMLButtonElement).disabled).toBe(true);
  expect(desk().getByText("2 waiting")).toBeTruthy();
  expect(waitsSay().some((s) => s?.startsWith("Permission"))).toBe(false);
  expect(crew().getByText("stopped").closest("li")?.textContent).toContain("pebble");
});

test("the clock advances between frames and the toast ages only while playing", async () => {
  const { user, to } = day();
  const bar = within(screen.getByRole("group", { name: "Replay of the Paper Kite day" }));
  const toast = "merged collab/cedar into main";
  to(32);
  expect(bar.getByText("0:32 / 1:38")).toBeTruthy();
  expect(bar.getByText(toast)).toBeTruthy();
  await user.click(bar.getByRole("button", { name: "Pause" }));
  to(42);
  expect(bar.getByText("0:32 / 1:38")).toBeTruthy();
  expect(bar.getByText(toast)).toBeTruthy();
  await user.click(bar.getByRole("button", { name: "Play" }));
  to(45);
  expect(bar.getByText("0:35 / 1:38")).toBeTruthy();
  expect(bar.getByText(toast)).toBeTruthy();
  to(46);
  expect(bar.getByText("0:36 / 1:38")).toBeTruthy();
  expect(bar.queryByText(toast)).toBeNull();
});

test("the plan title is not repeated in the body of the desk", async () => {
  const { user, to } = day();
  to(23);
  await user.click(waits().getByRole("button", { name: /^Plan/ }));
  expect(desk().getAllByText("Verify the offline queue without changing it")).toHaveLength(1);
  expect(desk().getByText("Compare the two saved batches.")).toBeTruthy();
});

test("a question answers on the desk; a poll's pick is sent and its Vote, off as recorded, says why", async () => {
  const { user, to } = day();
  to(40);
  await user.click(waits().getByRole("button", { name: /^Question/ }));
  expect(desk().getByRole("heading", { level: 2 }).textContent).toBe("Should the empty preview keep its header?");
  expect((desk().getByRole("button", { name: "Send answers" }) as HTMLButtonElement).disabled).toBe(true);
  await user.click(desk().getByRole("radio", { name: /Keep it/ }));
  expect(sent()).toBe("Sent 1: dock.question.body.options0 · pick · 0=0");
  await user.click(desk().getByRole("button", { name: "Send answers" }));
  expect(sent()).toBe("Sent 2: dock.question.body.options0 · submit · 0=0");
  expect(desk().getByText("Sent: Keep it")).toBeTruthy();
  expect((desk().getByRole("button", { name: "Dismiss" }) as HTMLButtonElement).disabled).toBe(true);
  expect(waitsSay().some((s) => s?.startsWith("Question"))).toBe(false);

  to(50);
  await user.click(waits().getByRole("button", { name: /^Poll/ }));
  await user.click(desk().getByRole("radio", { name: "Empty report" }));
  expect(sent()).toBe("Sent 3: dock.ballot.poll1 · pick · 1=1");
  const vote = desk().getByRole("button", { name: "Vote" }) as HTMLButtonElement;
  expect(vote.disabled).toBe(true);
  expect(vote.closest(".f-choice-row")?.textContent).toContain("Off as recorded");
});

test("the sample review answered from the tasks is sent once; the task then says what went", async () => {
  const { user, to } = day();
  to(40);
  const task = () => within(screen.getByRole("region", { name: "Tasks" })).getByRole("button", { name: /#43/ });
  await user.click(task());
  await user.click(desk().getByRole("button", { name: "Approve" }));
  await user.click(task());
  expect(screen.queryByRole("complementary", { name: "Decision desk" })).toBeNull();
  expect(sent()).toBe("Sent 1: sample.review.43 · Approve");
  expect(task().textContent).toContain("Sent: Approve");
  expect(waitsSay().some((s) => s?.startsWith("Review"))).toBe(false);
});

test("a pick shows in the talk and on the desk alike, and stays when the desk closes and opens again", async () => {
  const { user, to } = day();
  to(40);
  const talk = () => within(screen.getByLabelText("The group's talk"));
  await user.click(waits().getByRole("button", { name: /^Question/ }));
  await user.click(desk().getByRole("radio", { name: /Keep it/ }));
  expect((talk().getByRole("radio", { name: /Keep it/ }) as HTMLElement).getAttribute("aria-checked")).toBe("true");
  await user.click(desk().getByRole("button", { name: "Close the desk" }));
  await user.click(waits().getByRole("button", { name: /^Question/ }));
  expect(desk().getByRole("radio", { name: /Keep it/ }).getAttribute("aria-checked")).toBe("true");
  expect((desk().getByRole("button", { name: "Send answers" }) as HTMLButtonElement).disabled).toBe(false);
  expect(sent()).toBe("Sent 1: dock.question.body.options0 · pick · 0=0");
});

test("the end of the recording keeps its last view and the plan; Start again plays the day from nothing", async () => {
  const { user, to } = day();
  to(100);
  const talk = screen.getByLabelText("The group's talk");
  expect(talk.querySelector('[data-node="main.13.plan.approve13"]')).toBeTruthy();
  expect(talk.textContent).toContain("1:38 / 1:38");
  expect(waitsSay()[0]).toBe("Plan Verify the offline queue without changing it");
  await user.click(screen.getByRole("button", { name: "Start again" }));
  expect(screen.getByLabelText("The group's talk").querySelector('[data-node="main.13"]')).toBeNull();
  expect(screen.getByLabelText("The group's talk").textContent).toContain("0:00 / 1:38");
  to(125);
  expect(screen.getByLabelText("The group's talk").querySelector('[data-node="main.13.plan.approve13"]')).toBeTruthy();
});

test("fast Turkish typing with the app's echo 100 ms late loses no letter and keeps the caret at the end", async () => {
  const { to } = day();
  to(5);
  const box = screen.getByRole("textbox", { name: "Message to the group" }) as HTMLTextAreaElement;
  box.focus();
  const said = "Çağrı, şu öğleden önce İzmir'e gidiyor";
  // a letter every 30 ms: each echo comes back while three more letters are on their way
  for (const letter of said) {
    act(() => {
      const at = box.selectionStart;
      fireEvent.change(box, { target: { value: box.value.slice(0, at) + letter + box.value.slice(at), selectionStart: at + 1 } });
      box.setSelectionRange(at + 1, at + 1);
      vi.advanceTimersByTime(30);
    });
    expect(box.value.endsWith(letter)).toBe(true);
  }
  act(() => { vi.advanceTimersByTime(200); });
  expect(box.value).toBe(said);
  expect(box.selectionStart).toBe(said.length);
  // a key still composing a letter does not send
  fireEvent.keyDown(box, { key: "Enter", keyCode: 229 });
  expect(sent()).toBeUndefined();
  fireEvent.keyDown(box, { key: "Enter" });
  expect(sent()).toBe(`Sent 1: dock.line.ed · send · ${said}`);
});

test("narrow: a decision opened and closed leaves the talk's place and the draft as they were", async () => {
  setWidth(360);
  const { user, to } = day();
  to(80);
  const stream = screen.getByLabelText("The group's talk");
  const box = screen.getByRole("textbox", { name: "Message to the group" }) as HTMLTextAreaElement;
  fireEvent.change(box, { target: { value: "yarım kalan taslak" } });
  stream.scrollTop = 420;
  const read = stream.scrollTop;
  await user.click(waits().getByRole("button", { name: /^Permission/ }));
  expect(stream.closest("main")?.hasAttribute("inert")).toBe(true);
  await user.click(desk().getByRole("button", { name: "Talk" }));
  expect(screen.getByLabelText("The group's talk")).toBe(stream);
  expect(stream.scrollTop).toBe(read);
  expect((screen.getByRole("textbox", { name: "Message to the group" }) as HTMLTextAreaElement).value).toBe("yarım kalan taslak");
});

test("what waits keeps one line: what does not fit goes whole behind +N, out of reach in the strip", async () => {
  // the third item wraps to a second line, which the strip does not show
  const top = vi.spyOn(HTMLElement.prototype, "offsetTop", "get").mockImplementation(function (this: HTMLElement) {
    return this.tagName === "LI" && this.parentElement?.lastElementChild === this && this.parentElement.children.length > 2 ? 30 : 0;
  });
  try {
    const { user, to } = day();
    to(80);
    const strip = screen.getByRole("group", { name: "What waits for you" });
    const more = within(strip).getByRole("button", { name: "1 more waiting" });
    expect(more.textContent).toBe("+1");
    expect(strip.querySelector("ul")!.lastElementChild!.hasAttribute("inert")).toBe(true);
    await user.click(more);
    const list = screen.getByRole("dialog", { name: "More that waits for you" });
    await user.click(within(list).getByRole("button", { name: /Preview the saved report/ }));
    expect(desk().getByRole("heading", { level: 2 }).textContent).toBe("Preview the saved report");
    expect(desk().getByText("Sample")).toBeTruthy();
    // its item is out of reach in the strip: Esc gives the focus to +1, not to the page
    await user.keyboard("{Escape}");
    expect(screen.queryByRole("complementary", { name: "Decision desk" })).toBeNull();
    expect(document.activeElement).toBe(within(screen.getByRole("group", { name: "What waits for you" })).getByRole("button", { name: "1 more waiting" }));
    // narrow: the strip moves onto the desk and back, and marks the item out of reach only once back
    setWidth(360);
    await user.click(within(screen.getByRole("group", { name: "What waits for you" })).getByRole("button", { name: "1 more waiting" }));
    await user.click(within(screen.getByRole("dialog", { name: "More that waits for you" })).getByRole("button", { name: /Preview the saved report/ }));
    await user.keyboard("{Escape}");
    expect(screen.queryByRole("complementary", { name: "Decision desk" })).toBeNull();
    expect(document.activeElement).toBe(within(screen.getByRole("group", { name: "What waits for you" })).getByRole("button", { name: "1 more waiting" }));
  } finally {
    top.mockRestore();
  }
});

test("every kind, property and role still pending in the registry says why", () => {
  const { reason, kinds, roles } = registry.pending;
  const said = reason.overrides as Record<string, string>;
  for (const [kind, props] of Object.entries(kinds)) {
    for (const prop of props) expect(said[`${kind}.${prop}`] ?? said[kind], `${kind}.${prop}`).toMatch(/\w{4,}.*\./);
  }
  for (const role of roles) expect(said[`role ${role.split(".")[0]}`] ?? said[`role ${role}`], role).toMatch(/\w{4,}.*\./);
});
