import assert from "node:assert/strict";
import { join } from "node:path";
import { installKindPage, ternRole } from "./kind-browser.mjs";

const node = (id, k, p = {}, c = []) => ({ id, k, p, c });
const avatar = id => node(id, "avatar", { text: "alice", seed: "alice", size: "sm", variant: "pixel", palette: 1 });
const composer = node("dock.line", "col", { composerPart: "composer" }, [node("dock.line.ed", "editor", { placeholder: "Message the group" })]);
const choices = [["0", "Text files", "Easy to inspect and compare."], ["1", "Database", "Keep structured results for later analysis."], ["other", "Other…"]]
  .map(([value, label, detail]) => ({ value, label, detail }));
const permission = more => node("dock.card", "tool", { name: "bash", status: "ask", confirm: "card", ask: { always: true },
  permission: { member: "alice", request: "wants to run a command", ...more } }, [avatar("dock.card.avatar")]);
const cards = {
  ask: node("dock.card", "col", { role: "collab.view.ask" }, [avatar("dock.card.avatar"),
    node("dock.card.body", "col", { role: "collab.choice.body", gap: "sm" }, [
      node("dock.card.body.header", "text", { text: "Storage", role: "collab.question.heading" }),
      node("dock.card.body.options0", "questions", { variant: "steps", step: 0, submit: "Send answers", answers: {},
        items: [{ id: "0", prompt: "Where should the build write its results?", description: "Select one answer.", choices, multi: false, required: true }] })]),
    node("dock.card.foot", "row", { gap: "sm", justify: "end", wrap: true }, [node("dock.card.foot.dismiss", "button", { text: "Dismiss" })])]),
  permission: permission({ literal: "cargo nextest run" }),
  "permission-empty": permission(),
};
const others = {
  approval: node("dock.card", "tool", { title: "@ann", status: "ask", confirm: "card", targetKind: "command", command: "cargo test", ask: { text: "cargo test" } }),
  tray: node("dock.card", "col", { role: ternRole("tray") }, ["ann", "bob"].map(name => node(`dock.card.${name}`, "col",
    { role: ternRole("tray.card"), item: "agent", ref: name, status: "running" }, [node(`dock.card.${name}.head`, "row", { role: ternRole("tray.head") },
      [node(`dock.card.${name}.name`, "text", { text: `@${name}`, role: ternRole("tray.name") })])]))),
  queue: node("dock.card", "col", { role: "collab.view.queue" }, [node("dock.card.0", "row", { role: "collab.view.queue.item" },
    [node("dock.card.0.text", "text", { text: "A queued message" }), node("dock.card.0.x", "button", { icon: "x", title: "Remove" })])]),
  composer: undefined,
  "composer-focus": undefined,
};

/** The first dock row touches the dock's clip, so its edge must be inside its own box in every engine. */
export async function verifyDockEdges(base, engine, browser, shots) {
  const page = await browser.newPage({ viewport: { width: 1440, height: 900 }, deviceScaleFactor: 2 });
  const failures = [];
  try {
    await page.goto(`${base}/framework.html`);
    await installKindPage({ evaluate: expression => page.evaluate(expression) });
    for (const [width, height] of [[1440, 900], [390, 700]]) for (const dark of [false, true]) for (const [name, row] of Object.entries({ ...cards, ...others })) {
      const label = `${engine}-${name}-${width}-${dark ? "dark" : "light"}`;
      await page.setViewportSize({ width, height });
      const main = node("main", "col", {}, Array.from({ length: 60 }, (_, i) => node(`main.${i}`, "md", { text: `Transcript line ${i + 1}` })));
      const records = [{ dir: "out", verb: "o", body: { id: "s1", role: "demo.chat" } }, { dir: "out", verb: "f", body: { sf: "s1", s: 1, ops: [
        ["add", "main", "s1", null, main], ["add", "dock", "s1", null, node("dock", "col", {}, row ? [row, composer] : [composer])],
        ...name === "composer-focus" ? [["focus", "dock.line.ed"]] : []] } }];
      await page.evaluate(({ records, dark, height }) => window.drawKind(records, dark, 300, { reader: true, height }), { records, dark, height });
      if (name === "composer-focus") {
        await page.locator('[data-id="dock.line.ed"]').click();
        await page.waitForTimeout(50); // The page gives the key box the focus after the release.
        await page.keyboard.press("Tab");
      }
      const id = row ? "dock.card" : "dock.line";
      const layout = await page.evaluate(id => {
        const root = document.querySelector(".tsp-surface").shadowRoot, box = el => el.getBoundingClientRect();
        const card = root.querySelector(`[data-id="${id}"]`), dock = root.querySelector(".cb-dock"), head = card.querySelector(".cb-decision-head");
        const body = card.querySelector(".cb-decision-body:not(:empty)"), band = card.querySelector(".cb-decision-band");
        const { x, y, width, height } = box(card), content = head && box(head.querySelector(".cb-avatar"));
        return { x, y, width, height, dockTop: box(dock).top, ring: getComputedStyle(card).outlineStyle,
          composerBottom: box(root.querySelector('[data-composer-part="composer"]')).bottom,
          lastRow: box(root.querySelector('[data-id="main.59"]')).bottom,
          head: head && { top: content.top - y, side: content.left - x, below: (body ? box(head).bottom - 1 : box(band).top) - content.bottom,
            body: body && box(body).top + parseFloat(getComputedStyle(body).paddingTop) - box(head).bottom } };
      }, id);
      const edges = await edgePixels(page, layout);
      console.log(`${label}: ${JSON.stringify({ ...layout, edges })}`);
      if (shots) await page.screenshot({ path: join(shots, `dock-edge-${label}.png`) });
      // The approval card and the tray draw a half-pixel ring: it is the device pixel just outside their box.
      if (["approval", "tray"].includes(name) && edges.top[3].every((value, i) => Math.abs(value - edges.top[0][i]) <= 3)) {
        failures.push(`${label}: the top edge has no ring`);
      }
      if (name === "composer-focus" && layout.ring !== "solid") failures.push(`${label}: no focus ring to check`);
      const line = edges.line.join();
      if (name === "composer" && !edges.top.some(pixel => pixel.join() === line)) failures.push(`${label}: the top edge has no line`);
      if (!cards[name]) continue;
      const { head } = layout, near = (a, b) => Math.abs(a - b) <= 1;
      if (![edges.top, edges.left, edges.right].every(side => side.some(pixel => pixel.join() === line))) failures.push(`${label}: an edge has no line`);
      if (!near(head.top, head.side) || !near(head.below, name === "permission-empty" ? head.top : 10) || head.body != null && !near(head.body, 10)) {
        failures.push(`${label}: head row ${JSON.stringify(head)}`);
      }
      if (layout.y < 0 || layout.composerBottom > height || layout.lastRow > layout.dockTop + 0.5) failures.push(`${label}: the dock does not fit`);
    }
  } finally { await page.close(); }
  assert.deepEqual(failures, [], `${engine}: decision cards show their line at each edge and keep the head row's space`);
  console.log(`${engine}: decision cards show their line at each edge and keep the head row's space`);
}

/** The device pixels from 2 px outside to 2 px inside each edge, away from the corners. */
async function edgePixels(page, { x, y, width, height }) {
  const clip = { x: Math.floor(x) - 4, y: Math.floor(y) - 4, width: Math.ceil(width) + 9, height: Math.ceil(height) + 9 };
  const png = await page.screenshot({ clip });
  return page.evaluate(async ({ png, box, clip }) => {
    const bytes = Uint8Array.from(atob(png), c => c.charCodeAt(0));
    const image = await createImageBitmap(new Blob([bytes], { type: "image/png" }));
    const canvas = document.createElement("canvas");
    canvas.width = image.width; canvas.height = image.height;
    const ctx = canvas.getContext("2d");
    ctx.drawImage(image, 0, 0);
    const left = (box.x - clip.x) * 2, top = (box.y - clip.y) * 2, right = left + box.width * 2, bottom = top + box.height * 2;
    const read = (a, b) => [...ctx.getImageData(Math.floor(a), Math.floor(b), 1, 1).data.slice(0, 3)];
    const steps = [-4, -3, -2, -1, 0, 1, 2, 3], midX = (left + right) / 2, midY = top + 40;
    const sides = { top: steps.map(d => read(midX, top + d)), left: steps.map(d => read(left + d, midY)),
      right: steps.map(d => read(right - 1 - d, midY)), bottom: steps.map(d => read(midX, bottom - 1 - d)) };
    const probe = document.querySelector(".tsp-surface").shadowRoot.querySelector(".cb-dock").appendChild(document.createElement("i"));
    probe.style.color = "var(--theme-line)";
    ctx.fillStyle = getComputedStyle(probe).color;
    probe.remove();
    ctx.fillRect(0, 0, 1, 1);
    return { line: read(0, 0), ...sides };
  }, { png: png.toString("base64"), box: { x, y, width, height }, clip });
}
