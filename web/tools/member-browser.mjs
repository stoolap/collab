import assert from "node:assert/strict";
import { readFileSync } from "node:fs";

async function panel({ id, stream, gap, size, task, font, recorded }) {
  const out = (verb, body) => ({ dir: "out", verb, body });
  const overlay = { id, k: "overlay", p: { side: "right", head: "Member activity", size }, c: [
    { id: stream, k: "scroll", p: { stick: "end", gap, max: { h: "8lines" } }, c: Array.from({ length: 12 }, (_, i) =>
      i % 2 === 0 ? { id: `${stream}.${i}`, k: "text", p: { text: "Inspecting the saved report" } }
        : { id: `${stream}.${i}`, k: "tool", p: { name: "bash", title: "Read the report", status: "done" } }) },
  ] };
  if (task) overlay.c.unshift({ id: `${id}.agent`, k: "agent", p: recorded ?? {
    name: "@member", agent: "writer", status: "running", task, badges: [{ text: "loop", tone: "warning" }],
    stats: { context: 0.41, done: 0.64, age: 519000, cost: 0.25 },
  } });
  await window.drawRecording([out("o", { id: "panel", mode: "inline" }),
    out("f", { sf: "panel", s: 1, ops: [["add", "layer", "panel", null, { id: "layer", k: "col", c: [overlay] }]] })], null, false, true);
  const root = document.querySelector(".tsp-surface").shadowRoot;
  const view = root.querySelector(".sf-scroll-view");
  const rect = el => el.getBoundingClientRect();
  if (task) {
    if (font) root.querySelector(".sf-surface").style.setProperty("--tsp-sans", font);
    const row = root.querySelector(".sf-agent-row");
    const stats = row.querySelector(".sf-agent-stats");
    const elapsed = stats.querySelector(".time");
    const title = row.querySelector(".sf-agent-task");
    const critical = [stats.querySelector(".done"), stats.querySelector(".sf-agent-meter"), elapsed];
    const range = document.createRange();
    range.selectNodeContents(elapsed);
    const center = el => (rect(el).top + rect(el).bottom) / 2;
    const taskBox = rect(title), statsBox = rect(stats);
    return {
      width: rect(root.querySelector(".sf-ov-card")).width,
      lines: range.getClientRects().length,
      aligned: critical.every(el => Math.abs(center(el) - center(elapsed)) < 1),
      contained: row.scrollWidth === row.clientWidth && (taskBox.right <= statsBox.left || taskBox.bottom <= statsBox.top),
      truncated: title.clientWidth > 0 && title.scrollWidth > title.clientWidth && getComputedStyle(title).textOverflow === "ellipsis",
      title: title.title,
      boxes: [...row.children].map(el => [el.className, rect(el).width]),
    };
  }
  const jumpButton = () => view.parentElement.querySelector(".sf-scroll-jump");
  const gapBelow = () => view.scrollHeight - view.clientHeight - view.scrollTop;
  const waitFor = async (predicate, expected) => {
    const deadline = performance.now() + 2000;
    while (performance.now() < deadline) {
      const result = predicate();
      if (result) return result;
      await new Promise(resolve => setTimeout(resolve, 16));
    }
    throw new Error(`${stream}: expected ${expected}; top ${view.scrollTop}, gap ${gapBelow()}, jump ${!!jumpButton()}`);
  };
  // Let the first font/layout change reach the pinned panel before moving its scroll position.
  await document.fonts.ready;
  await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
  const space = rect(view.children[1]).top - rect(view.children[0]).bottom;
  await waitFor(() => gapBelow() <= 1 && !jumpButton(), "the panel to start at the end");
  view.scrollTop = 0;
  view.dispatchEvent(new Event("scroll"));
  const jump = await waitFor(jumpButton, "the panel jump after scrolling up");
  const clear = rect(jump).top >= rect(view).bottom;
  jump.click();
  await waitFor(() => gapBelow() <= 1 && !jumpButton(), "the panel to return to the end");
  return { space, clear };
}

export async function verifyPanelStreams(evaluate) {
  for (const [id, key, gap, space] of [["member", "stream", "sm", 6], ["inbox", "thread", "sm", 6],
    ["other", "stream", undefined, 0], ["member", "stream", "xs", 2]]) {
    const args = { id: `layer.${id}`, stream: `layer.${id}.${key}`, gap };
    assert.deepEqual(await evaluate(`(${panel})(${JSON.stringify(args)})`), { space, clear: true }, args.stream);
  }
}

export async function verifyMemberHeader(evaluate) {
  const task = "task 2113 — A long task title must leave the context bar and elapsed time on the same row";
  for (const font of [undefined, "DejaVu Sans Mono, monospace"]) for (const [size, width] of [["sm", 320], ["md", 400], ["lg", 560]]) {
    const args = { id: "layer.member", stream: "layer.member.stream", gap: "sm", size, font, task };
    const { boxes, ...actual } = await evaluate(`(${panel})(${JSON.stringify(args)})`);
    assert.deepEqual(actual, { width, lines: 1, aligned: true, contained: true, truncated: true, title: task },
      `${width}px, ${font ?? "default font"}: ${JSON.stringify(boxes)}`);
  }
  const fixture = readFileSync(new URL("../fixtures/kinds/agent.jsonl", import.meta.url), "utf8").trim().split("\n").map(JSON.parse);
  const recorded = fixture.flatMap(record => record.body?.ops ?? []).find(op => op[0] === "add" && op[1] === "main")[4].c
    .find(node => node.id === "main.running").p;
  const args = { id: "layer.member", stream: "layer.member.stream", gap: "sm", size: "sm", task: recorded.task, recorded };
  const { boxes, ...actual } = await evaluate(`(${panel})(${JSON.stringify(args)})`);
  assert.deepEqual(actual, { width: 320, lines: 1, aligned: true, contained: true, truncated: true, title: recorded.task },
    `320px, complete agent fixture: ${JSON.stringify(boxes)}`);
}
