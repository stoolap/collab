import assert from "node:assert/strict";

async function panel({ id, stream, gap }) {
  const out = (verb, body) => ({ dir: "out", verb, body });
  const overlay = { id, k: "overlay", p: { side: "right", head: "Member activity" }, c: [
    { id: stream, k: "scroll", p: { stick: "end", gap, max: { h: "8lines" } }, c: Array.from({ length: 12 }, (_, i) =>
      i % 2 === 0 ? { id: `${stream}.${i}`, k: "text", p: { text: "Inspecting the saved report" } }
        : { id: `${stream}.${i}`, k: "tool", p: { name: "bash", title: "Read the report", status: "done" } }) },
  ] };
  await window.drawRecording([out("o", { id: "panel", mode: "inline" }),
    out("f", { sf: "panel", s: 1, ops: [["add", "layer", "panel", null, { id: "layer", k: "col", c: [overlay] }]] })], null, false, true);
  const root = document.querySelector(".tsp-surface").shadowRoot;
  const view = root.querySelector(".sf-scroll-view");
  const rect = el => el.getBoundingClientRect();
  const tick = () => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
  const space = rect(view.children[1]).top - rect(view.children[0]).bottom;
  view.scrollTop = 0;
  await tick();
  const jump = root.querySelector(".sf-scroll-jump");
  const clear = rect(jump).top >= rect(view).bottom;
  jump.click();
  await tick();
  return { space, clear, atEnd: view.scrollHeight - view.clientHeight - view.scrollTop <= 1 };
}

export async function verifyPanelStreams(evaluate) {
  for (const [id, key, gap, space] of [["member", "stream", "sm", 6], ["inbox", "thread", "sm", 6],
    ["other", "stream", undefined, 0], ["member", "stream", "xs", 2]]) {
    const args = { id: `layer.${id}`, stream: `layer.${id}.${key}`, gap };
    assert.deepEqual(await evaluate(`(${panel})(${JSON.stringify(args)})`), { space, clear: true, atEnd: true }, args.stream);
  }
}
