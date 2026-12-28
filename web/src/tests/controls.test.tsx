// @vitest-environment jsdom
import { readFileSync } from "node:fs";
import { act, fireEvent } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { expect, test } from "vitest";
import { parseRecording } from "../link/recording";
import { mountTsp } from "../tsp";
import { isPaneReport } from "./tsp-fixture";
import { hits } from "../tsp/kinds/controls";
import { webReplayRoles } from "../tsp/role-names";
import { webSelector } from "../tsp/sheet";

const kinds = "fixtures/kinds/";
const out = (verb: string, body: unknown) => ({ dir: "out" as const, verb, body });
const add = (id: string, parent: string, k: string, p = {}, c: unknown[] = []) => ["add", id, parent, null, { id, k, p, c }];

function mount() {
  const host = document.createElement("main");
  document.body.append(host);
  const sent: Record<string, unknown>[] = [];
  const tsp = mountTsp(host, { send: message => { if (message.verb === "e" && !isPaneReport(message)) sent.push(message.body); } });
  const shadow = () => host.firstElementChild!.shadowRoot!;
  const node = (id: string) => shadow().querySelector<HTMLElement>(`[data-id="${id}"]`)!;
  const done = () => { act(() => tsp.dispose()); host.remove(); };
  return { tsp, sent, shadow, node, done };
}

test("message search restores its list scroll and does not give it to a new query", () => {
  const view = mount();
  let s = 0;
  const list = (id: string) => add(id, "body", "list", { role: "collab.view.inbox.matches", grow: true }, [
    { id: `${id}.a`, k: "item", p: { label: "A result" } },
  ]);
  const frame = (...ops: unknown[]) => act(() => view.tsp.accept(out("f", { sf: "s", s: ++s, ops })));
  act(() => view.tsp.accept(out("o", { id: "s" })));
  frame(add("body", "s", "col"), list("matches-1"));
  const scroll = () => view.shadow().querySelector<HTMLElement>(".cb-list-scroll")!;
  scroll().scrollTop = 170;
  fireEvent.scroll(scroll());
  frame(["del", "matches-1"], add("thread", "body", "col"));
  frame(["del", "thread"], list("matches-1"));
  expect(scroll().scrollTop).toBe(170);
  frame(["del", "matches-1"], list("matches-2"));
  expect(scroll().scrollTop).toBe(0);
  view.done();
});

test.each(["button", "buttons", "list", "item", "el", "tray"])("%s sends the events Tern recorded for the same gestures", async kind => {
  const view = mount();
  act(() => { for (const message of parseRecording(readFileSync(`${kinds}${kind}.jsonl`, "utf8"))) if (message.dir === "out") view.tsp.accept(webReplayRoles(message)); });
  const user = userEvent.setup();
  for (const line of readFileSync(`${kinds}events/${kind}.gestures`, "utf8").trim().split("\n")) {
    const [gesture, id] = line.split(/ (.*)/s);
    // A target that starts with `.` or `[` is a CSS selector: a menu row the view draws itself.
    const target = /^[.[]/.test(id) ? view.shadow().querySelector<HTMLElement>(webSelector(id))! : view.node(id);
    if (gesture === "menu") await user.pointer({ keys: "[MouseRight]", target });
    else await user[gesture === "dblclick" ? "dblClick" : "click"](target);
  }
  const tern = readFileSync(`${kinds}events/${kind}.events`, "utf8").trim().split("\n").map(line => JSON.parse(line));
  expect(view.sent).toEqual(tern);
  view.done();
});

test("an item's own actions replace select and activate, and a double click runs its click once", async () => {
  const view = mount();
  act(() => {
    view.tsp.accept(out("o", { id: "s" }));
    view.tsp.accept(out("f", { sf: "s", s: 1, ops: [add("main", "s", "col", {}, [
      { id: "files", k: "list", c: [
        { id: "a", k: "item", p: { label: "a", actions: { dblclick: "edit=1" } } },
        { id: "b", k: "item", p: { label: "b", actions: { click: "open" } } },
      ] },
      { id: "lone", k: "item", p: { label: "Outside a list" } },
    ])] }));
  });
  const user = userEvent.setup();
  await user.dblClick(view.node("a"));
  // Tern 0.9.59 sends this double click's `activate` before the click's `action`; a browser clicks first.
  await user.dblClick(view.node("b"));
  await user.click(view.node("lone"));
  expect(view.sent).toEqual([
    { ev: "select", id: "files", item: "a", sf: "s" },
    { ev: "select", id: "files", item: "a", sf: "s" },
    { ev: "action", id: "a", act: "edit", value: "1", sf: "s" },
    { ev: "action", id: "b", act: "open", sf: "s" },
    { ev: "activate", id: "files", item: "b", sf: "s" },
    { ev: "select", id: "lone", item: "lone", sf: "s" },
  ]);
  view.done();
});

test("an own action named select or activate goes out as an action, not as the row's gesture", async () => {
  const view = mount();
  act(() => {
    view.tsp.accept(out("o", { id: "s" }));
    view.tsp.accept(out("f", { sf: "s", s: 1, ops: [add("main", "s", "list", {}, [
      { id: "a", k: "item", p: { label: "a", actions: { click: "select", dblclick: "activate" } } },
    ])] }));
  });
  await userEvent.setup().dblClick(view.node("a"));
  expect(view.sent).toEqual([
    { ev: "action", id: "a", act: "select", sf: "s" },
    { ev: "action", id: "a", act: "activate", sf: "s" },
  ]);
  view.done();
});

test("a virtual list's rows only select and activate: their own actions are not wired", async () => {
  const view = mount();
  const row = (id: string) => ({ id, k: "item", p: { label: id, actions: { click: "open", dblclick: "edit" } } });
  const many = (prefix: string) => Array.from({ length: 201 }, (_, i) => row(`${prefix}${i}`));
  act(() => {
    view.tsp.accept(out("o", { id: "s" }));
    view.tsp.accept(out("f", { sf: "s", s: 1, ops: [add("main", "s", "col", {}, [
      { id: "flag", k: "list", p: { virtual: true }, c: [row("v")] },
      { id: "long", k: "list", c: many("l") },
      // A long list with another kind among its rows stays mounted, and its rows keep their actions.
      { id: "mixed", k: "list", c: [...many("m"), { id: "head", k: "text", p: { text: "More" } }] },
    ])] }));
  });
  const user = userEvent.setup();
  await user.dblClick(view.node("v"));
  await user.click(view.node("l0"));
  await user.click(view.node("m0"));
  expect(view.sent).toEqual([
    { ev: "select", id: "flag", item: "v", sf: "s" },
    { ev: "select", id: "flag", item: "v", sf: "s" },
    { ev: "activate", id: "flag", item: "v", sf: "s" },
    { ev: "select", id: "long", item: "l0", sf: "s" },
    { ev: "action", id: "m0", act: "open", sf: "s" },
  ]);
  view.done();
});

test("a control inside a row with an action sends only its own event, by mouse, keys or a direct click", async () => {
  const view = mount();
  act(() => {
    view.tsp.accept(out("o", { id: "s" }));
    view.tsp.accept(out("f", { sf: "s", s: 1, ops: [add("main", "s", "col", {}, [{ id: "row", k: "row", p: { actions: { click: "row" } }, c: [
      { id: "ok", k: "button", p: { text: "OK", actions: { click: "approve" } } },
      { id: "no", k: "button", p: { text: "No", disabled: true } },
      { id: "wait", k: "button", p: { text: "Wait", busy: true } },
      { id: "it", k: "item", p: { label: "Item" } },
    ] }])] }));
  });
  let sequence = 1;
  const frame = () => act(() => view.tsp.accept(out("f", { sf: "s", s: ++sequence, ops: [] })));
  const user = userEvent.setup();
  for (const id of ["ok", "no", "wait", "it"]) await user.click(view.node(id));
  for (const id of ["ok", "no", "wait"]) {
    act(() => view.node(id).focus());
    frame();
    await user.keyboard("{Enter}");
    frame();
    await user.keyboard(" ");
    frame();
    act(() => view.node(id).click());
  }
  act(() => view.node("it").click());
  frame();
  await user.click(view.node("row"));
  const approve = { ev: "action", id: "ok", act: "approve", sf: "s" };
  const select = { ev: "select", id: "it", item: "it", sf: "s" };
  expect(view.sent).toEqual([approve, select, approve, approve, approve, select, { ev: "action", id: "row", act: "row", sf: "s" }]);
  view.done();
});

test("an open button with a web address opens on the viewer, not in the group", async () => {
  const view = mount();
  const url = "https://example.invalid/sign-in";
  const button = (id: string, href: string, props = {}) => ({ id, k: "button", p: { text: id, href, actions: { click: "open" }, ...props } });
  act(() => {
    view.tsp.accept(out("o", { id: "s" }));
    view.tsp.accept(out("f", { sf: "s", s: 1, ops: [add("main", "s", "col", {}, [
      button("open", url), button("mail", "mailto:fixture@example.invalid"), button("no-host", "https://"),
      button("copy", url, { actions: { click: "copy" } }), button("disabled", url, { disabled: "Not ready" }),
      button("busy", url, { busy: true }),
    ])] }));
  });
  // The packaged viewer also observes this native click in capture, before the controls' handlers.
  const opened: string[] = [];
  view.shadow().addEventListener("click", event => {
    const anchor = event.composedPath().find(node => node instanceof HTMLAnchorElement);
    if (!anchor || anchor.target !== "_blank" || event.defaultPrevented) return;
    opened.push(anchor.href);
    event.preventDefault();
  }, true);
  const user = userEvent.setup();
  try {
    const link = view.node("open");
    expect(link.tabIndex).toBe(0);
    act(() => link.focus());
    expect(view.shadow().activeElement).toBe(link);
    await user.keyboard("{Enter}");
    expect(view.sent).toEqual([]);
    expect(opened).toEqual([url]);
    await user.click(link);
    expect(view.sent).toEqual([]);
    expect(opened).toEqual([url, url]);
    for (const id of ["disabled", "busy", "mail", "no-host", "copy"]) await user.click(view.node(id));
    expect(opened).toEqual([url, url]);
    expect(view.sent).toEqual([
      { ev: "action", id: "mail", act: "open", sf: "s" },
      { ev: "action", id: "no-host", act: "open", sf: "s" },
      { ev: "action", id: "copy", act: "copy", sf: "s" },
    ]);
  } finally {
    view.done();
  }
});

test("an unknown prop leaves a button's action on, and an unknown kind turns its controls' off, as in Tern", async () => {
  const view = mount();
  const recording = [...parseRecording(readFileSync("fixtures/unknown-prop.jsonl", "utf8"))];
  act(() => { for (const message of recording) if (message.dir === "out") view.tsp.accept(message); });
  const user = userEvent.setup();
  for (const id of ["plain", "extra", "inner"]) await user.click(view.node(id));
  const tern = recording.filter(message => message.dir === "in" && (message.body as { ev?: string }).ev === "action").map(message => message.body);
  expect(tern.map(event => (event as { id: string }).id)).toEqual(["plain", "extra"]);
  expect(view.sent).toEqual(tern);
  view.done();
});

// Tern refuses such a frame; the web draws the region's children itself, so canAct checks the root's kind too.
test("a region root of an unknown kind turns its controls off, though the region draws them", async () => {
  const view = mount();
  act(() => {
    view.tsp.accept(out("o", { id: "s" }));
    view.tsp.accept(out("f", { sf: "s", s: 1, ops: [add("main", "s", "zzkind", {}, [
      { id: "inside", k: "button", p: { text: "Inside" } },
    ])] }));
  });
  await userEvent.setup().click(view.node("inside"));
  expect(view.sent).toEqual([]);
  view.done();
});

test("a button cancels an unfinished key on blur and a touch on pointercancel", async () => {
  const view = mount();
  act(() => {
    view.tsp.accept(out("o", { id: "s" }));
    view.tsp.accept(out("f", { sf: "s", s: 1, ops: [add("main", "s", "col", {}, [
      { id: "ok", k: "button", p: { text: "OK" } },
    ])] }));
  });
  const button = view.node("ok");
  act(() => button.focus());
  fireEvent.keyDown(button, { key: " " });
  act(() => { button.blur(); button.focus(); });
  fireEvent.keyUp(button, { key: " " });
  expect(view.sent).toEqual([]);

  const user = userEvent.setup();
  await user.pointer({ target: button, keys: "[TouchA>]" });
  fireEvent.pointerCancel(button);
  fireEvent.click(button, { detail: 1 });
  expect(view.sent).toEqual([]);
  view.done();
});

test("buttons draw their documented parts and states, and a group's size wins", () => {
  const view = mount();
  act(() => {
    view.tsp.accept(out("o", { id: "s" }));
    view.tsp.accept(out("f", { sf: "s", s: 1, ops: [add("main", "s", "col", {}, [
      { id: "go", k: "button", p: { text: "Deploy", variant: "primary", keys: ["cmd", "enter"], icon: "send" } },
      { id: "why", k: "button", p: { text: "Publish", disabled: "Sign in to publish", title: "Ignored" } },
      { id: "more", k: "button", p: { icon: "more", title: "More", variant: "odd" } },
      { id: "esc", k: "button", p: { text: "esc", size: "sm", title: "Close", aria: "Close" } },
      { id: "back", k: "button", p: { text: "Back", keys: ["esc"] } },
      { id: "clear", k: "button", p: { text: "Clear", keys: ["ctrl", "escape"] } },
      { id: "group", k: "buttons", p: { variant: "toolbar", size: "sm", label: "View" }, c: [
        { id: "find", k: "button", p: { icon: "search", size: "md", on: true } },
      ] },
    ])] }));
  });
  const go = view.node("go");
  expect(go.tagName).toBe("BUTTON");
  expect(go.className).toBe("cb cb-button cb-act");
  expect(go.dataset).toMatchObject({ variant: "primary", size: "md" });
  expect(go.title).toBe("");
  expect(go.dataset.tip).toBe("Deploy  cmd enter");
  expect([...go.children].map(child => child.className)).toEqual(["cb-btn-ic", "cb-btn-label", "cb-kbd kbds"]);
  expect(go.querySelector(".cb-btn-ic svg.ico")).not.toBeNull();
  expect([...go.querySelectorAll(".kbd")].map(cap => cap.textContent)).toEqual(["⌘", "⏎"]);
  // An unknown icon name draws nothing, and no keys draw no keycaps.
  expect(view.node("more").querySelector(".cb-btn-ic")!.childElementCount).toBe(0);
  expect(view.node("why").querySelector(".kbds")).toBeNull();
  expect(view.node("why").dataset.tip).toBe("Sign in to publish");
  const description = view.shadow().getElementById(view.node("why").getAttribute("aria-describedby")!)!;
  expect([description.hidden, description.textContent]).toEqual([true, "Sign in to publish"]);
  expect(view.node("why").getAttribute("aria-disabled")).toBe("true");
  const why = view.node("why");
  why.focus();
  act(() => view.tsp.accept(out("f", { sf: "s", s: 2, ops: [["set", "why", { disabled: "Wait for the connection" }]] })));
  expect(view.shadow().activeElement).toBe(why);
  expect(why.getAttribute("aria-describedby")).toBe(description.id);
  expect(description.textContent).toBe("Wait for the connection");
  expect(view.node("more").className).toContain("only-ic");
  expect(view.node("more").dataset.variant).toBe("default");
  // Tern's "esc" close cap draws an X here; the tip keeps the key.
  const esc = view.node("esc");
  expect([esc.textContent, esc.className, esc.dataset.variant, esc.dataset.size]).toEqual(["", "cb cb-button cb-act only-ic", "quiet", "md"]);
  expect([esc.dataset.tip, esc.getAttribute("aria-label"), !!esc.querySelector(".cb-btn-ic svg.ico")]).toEqual(["Close  Esc", "Close", true]);
  expect(esc.hasAttribute("aria-describedby")).toBe(false);
  // A labeled button draws no esc key cap either; its tip still names the key.
  expect([view.node("back").querySelector(".cb-btn-label")?.textContent, view.node("back").querySelector(".kbds"), view.node("back").dataset.tip]).toEqual(["Back", null, "Back  esc"]);
  expect([...view.node("clear").querySelectorAll(".kbd")].map(cap => cap.textContent)).toEqual(["⌃"]);
  expect(view.node("group").getAttribute("role")).toBe("toolbar");
  expect(view.node("group").getAttribute("aria-label")).toBe("View");
  expect(view.node("find").dataset.size).toBe("sm");
  expect(view.node("find").getAttribute("aria-pressed")).toBe("true");
  view.done();
});

test("a list marks its filter, shows its empty line and keeps the selection in its capped view", () => {
  expect(hits("Session Lifecycle", " LIFE ")).toEqual([[8, 12]]);
  expect(hits("session-lifecycle", "sl")).toEqual([[0, 1], [8, 9]]);
  expect(hits("abc", "abd")).toEqual([]);
  const view = mount();
  act(() => {
    view.tsp.accept(out("o", { id: "s" }));
    view.tsp.accept(out("f", { sf: "s", s: 1, ops: [add("main", "s", "col", {}, [
      { id: "files", k: "list", p: { filter: "rs", max: { lines: 2 }, selected: "c" }, c: [
        { id: "a", k: "item", p: { label: [{ t: "ma" }, { t: "in.rs", s: "strong" }], tone: "warning", icon: "file" } },
        { id: "b", k: "item", p: { label: "b", value: "3 KB", hint: ["cmd"] } },
        { id: "c", k: "item", p: { label: "c", disabled: true } },
      ] },
      { id: "none", k: "list", p: { empty: [{ t: "No files", s: "muted" }] } },
    ])] }));
  });
  const a = view.node("a");
  expect(a.querySelector(".cb-item-label")!.textContent).toBe("main.rs");
  expect(a.querySelector(".cb-item-label .cb-t-strong mark")?.textContent).toBe("rs");
  expect(a.querySelector(".cb-item-value")!.className).toContain("cb-hidden");
  expect(view.node("b").querySelector(".cb-item-hint")!.textContent).toBe("⌘");
  expect(view.node("b").querySelector(".cb-item-ic")!.childElementCount).toBe(0);
  expect(a.querySelector(".cb-item-hint")).toBeNull();
  expect(view.node("c").className).toContain("sel");
  expect(view.node("c").className).toContain("off");
  expect(view.node("c").getAttribute("aria-selected")).toBe("true");
  expect(view.node("files").classList.contains("cb-viewport")).toBe(true);
  expect(view.node("files").querySelector<HTMLElement>(".cb-list-scroll")!.style.maxHeight).toBe("calc(2 * var(--cb-row))");
  expect(view.node("files").querySelector(".cb-list-empty")!.className).toContain("cb-hidden");
  expect(view.node("none").querySelector(".cb-list-empty")!.textContent).toBe("No files");
  expect(view.node("none").querySelector(".cb-list-scroll")!.className).toContain("cb-hidden");
  view.done();
});

test("an inbox item draws its own parts and keeps the list action", async () => {
  const view = mount();
  act(() => {
    view.tsp.accept(out("o", { id: "s" }));
    view.tsp.accept(out("f", { sf: "s", s: 1, ops: [add("main", "s", "list", { selected: "plan" }, [
      { id: "plan", k: "item", p: { inboxRow: { name: "cedar", kind: "plan", time: "09:16", count: 2, unread: true, state: "approval" },
        mark: { variant: "pixel", seed: "cedar" }, detail: "Review the new rows." } },
      { id: "answer", k: "item", p: { inboxRow: { name: "finch", kind: "answer", time: "09:14", count: 1, unread: false } } },
      { id: "external", k: "item", p: { inboxRow: { name: "cedar (Paper Kite)", kind: "external", time: "09:13", count: 1, unread: false },
        mark: { variant: "pixel", seed: "cedar (Paper Kite)", icon: "folder" } } },
      { id: "failed", k: "item", p: { inboxRow: { name: "moss", kind: "turn failed", time: "09:12", count: 1, unread: true, state: "failed" } } },
    ])] }));
  });
  const plan = view.node("plan");
  expect(plan.getAttribute("aria-selected")).toBe("true");
  expect(plan.querySelector(".av-pixel-mark")?.getAttribute("aria-hidden")).toBe("true");
  expect(plan.querySelector(".cb-inbox-item-name")?.textContent).toBe("@cedar");
  // A mark that names an icon has no face.
  const external = view.node("external").querySelector(".av-pixel-mark")!;
  expect(external.querySelector("svg")).not.toBeNull();
  expect(external.querySelector(".av-pixel-grid")).toBeNull();
  const right = plan.querySelector(".cb-inbox-item-time");
  expect(right?.firstElementChild?.textContent).toBe("Needs approval");
  expect(right?.lastChild?.textContent).toBe("09:16");
  expect(plan.querySelector(".cb-inbox-item-unread")?.getAttribute("aria-label")).toBe("Unread");
  expect(plan.querySelector(".cb-inbox-item-preview")?.textContent).toBe("Review the new rows.");
  expect(plan.querySelector(".cb-inbox-item-count")?.textContent).toBe("2");
  expect(view.node("answer").querySelector(".cb-inbox-item-unread, .cb-inbox-item-count, .cb-inbox-item-tag")).toBeNull();
  expect(view.node("failed").classList.contains("cb-inbox-item-failed")).toBe(true);
  expect(view.node("failed").querySelector(".cb-inbox-item-tag")).toBeNull();
  await userEvent.setup().click(plan.querySelector<HTMLElement>(".cb-inbox-item-preview")!);
  expect(view.sent).toEqual([{ ev: "select", id: "main", item: "plan", sf: "s" }]);
  view.done();
});

test("a field names its control, shows the note its state picks and sends nothing of its own", () => {
  const view = mount();
  act(() => {
    view.tsp.accept(out("o", { id: "s" }));
    view.tsp.accept(out("f", { sf: "s", s: 1, ops: [add("main", "s", "col", {}, [
      { id: "port", k: "field", p: { label: "Port", hint: "Help", error: "Must be 1–65535", warning: "Ignored", required: true }, c: [{ id: "x", k: "button", p: { text: "x" } }] },
      { id: "plain", k: "field", p: { variant: "grid", error: true } },
    ])] }));
  });
  const port = view.node("port");
  expect(port.className).toBe("cb cb-field bad req");
  expect(port.dataset.variant).toBe("stacked");
  const byId = (id: string | null) => [...port.querySelectorAll("[id]")].find(el => el.id === id)!;
  expect(byId(port.getAttribute("aria-labelledby")).textContent).toBe("Port*");
  const note = byId(port.getAttribute("aria-describedby"));
  expect(note.getAttribute("role")).toBe("alert");
  expect(note.textContent).toBe("Must be 1–65535");
  expect(note.querySelector(".cb-field-ic svg.ico")).not.toBeNull();
  const plain = view.node("plain");
  expect(plain.className).toBe("cb cb-field bad nolbl nonote");
  expect(plain.getAttribute("aria-describedby")).toBeNull();
  expect(plain.style.getPropertyValue("--cb-field-lw")).toBe("calc(12 * var(--cb-cw))");
  fireEvent.click(port.querySelector(".cb-field-lbl")!);
  fireEvent.click(note);
  expect(view.sent).toEqual([]);
  view.done();
});
