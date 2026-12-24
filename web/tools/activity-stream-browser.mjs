import assert from "node:assert/strict";
import { mkdir, readFile } from "node:fs/promises";
import { join } from "node:path";
import { setTimeout as delay } from "node:timers/promises";
import { withScene } from "./today-browser.mjs";

const activity = "main.stream-activity";
const jobs = `${activity}.background`;
const markSelector = ".cb-background-mark";
const popupSelector = ".cb-background-pop";
const transcriptSelector = ".cb-main-viewport";

export async function verifyActivityStream(base, browser, corpus, shots) {
  const read = name => readFile(join(corpus, `paper-kite-stream-${name}.tsp`));
  const frame = async name => JSON.parse((await read(name)).toString().match(/\x1b_tsp;f;([^\x1b]*)\x1b\\/)[1]);
  // Use the frames produced by the Rust screen, then add stream traffic to the same surface.
  const initial = Buffer.concat(await Promise.all(["rest", "working", "live", "panel", "jobs"].map(read)));
  const open = await frame("open");
  const jobRows = open.ops.filter(op => op[0] === "add" && op[2] === jobs);
  const detail = (await frame("detail")).ops.find(op => op[0] === "add" && op[2] === jobs);
  const detailId = detail[1], watchId = `${jobs}.pebble/watch`;
  const log = Array.from({ length: 100 }, (_, i) => `Check ${i + 1}: exported headers match.`).join("\n");
  Object.assign(detail[4].p, { label: "@pebble · watch", command: "Watch the export checks", status: "running", log });
  const sets = [
    ["running", "rr", ["watch", "build"]],
    ["mixed", "prrf", ["paths", "audit", "watch", "build"]],
    ["completed", "f", ["paths", "audit"]],
  ];
  await mkdir(shots, { recursive: true });
  const failures = [];
  for (const [name, states, names] of sets) for (const mode of ["hover", "pinned"]) {
    const rows = jobRows.filter(op => names.includes(op[1].split("/").at(-1)))
      .map((op, index, selected) => [op[0], op[1], op[2], selected[index - 1]?.[1] ?? null, op[4]]);
    const actions = [];
    const where = `${name}/${mode}`;
    let sequence = open.s - 1, send, showingDetail = false, finishWork = false;
    const clickDuringStream = name === "mixed" && mode === "pinned";
    const workId = "main.stream-probe-work";
    await withScene(browser, base, initial, async (page, reader) => {
      const mark = reader.locator(markSelector), popup = reader.locator(popupSelector);
      const viewport = reader.locator(transcriptSelector);
      await mark.waitFor();
      send([["set", jobs, { states }]]);
      await page.waitForFunction(({ root, markSelector, transcriptSelector }) => {
        const view = root.querySelector(transcriptSelector);
        return root.querySelector(markSelector)?.getBoundingClientRect().top < view.getBoundingClientRect().bottom &&
          view.scrollHeight - view.clientHeight - view.scrollTop <= 2;
      }, { root: await reader.elementHandle(), markSelector, transcriptSelector });
      if (mode === "pinned") await mark.click();
      else await mark.hover();
      await popup.getByRole("button").first().hover();
      assert.equal(await viewport.getAttribute("data-following"), "");
      await reader.evaluate((el, { markSelector, popupSelector, transcriptSelector }) => {
        const mark = el.querySelector(markSelector), card = el.querySelector(popupSelector);
        const view = el.querySelector(transcriptSelector), first = card.getBoundingClientRect();
        const report = { cardGone: 0, markGone: 0, maxMove: 0, samples: 0, maxGap: 0, scrollBeforeFollow: 0, loading: 0 };
        const widths = new Set();
        const pending = new MutationObserver(() => {
          if (view.scrollHeight - view.clientHeight - view.scrollTop > 60) {
            // Queue a browser scroll notification before the resize observer pins the new end.
            // No wheel, key, touch or scrollbar input took place.
            view.scrollTop += 1;
          }
        });
        pending.observe(view.querySelector(".cb-main"), { childList: true });
        const contents = new MutationObserver(() => {
          if (el.querySelector(popupSelector)?.textContent === "Loading jobs…") report.loading++;
        });
        contents.observe(el, { childList: true });
        contents.observe(card, { childList: true });
        const seeScroll = () => {
          if (mark.getBoundingClientRect().top >= el.querySelector(".cb-dock").getBoundingClientRect().top)
            report.scrollBeforeFollow++;
        };
        view.addEventListener("scroll", seeScroll);
        let frame;
        const sample = () => {
          report.samples++;
          if (el.querySelector(markSelector) !== mark) report.markGone++;
          else widths.add(mark.getBoundingClientRect().width);
          if (el.querySelector(popupSelector) !== card) report.cardGone++;
          else {
            const box = card.getBoundingClientRect();
            // A detail has a different height, but it keeps the same anchor and width.
            const vertical = card.querySelector(".cb-background-detail") ? [] : ["top"];
            report.maxMove = Math.max(report.maxMove, ...["left", "right", "bottom", ...vertical].map(edge => Math.abs(box[edge] - first[edge])));
          }
          report.maxGap = Math.max(report.maxGap, view.scrollHeight - view.clientHeight - view.scrollTop);
          frame = requestAnimationFrame(sample);
        };
        frame = requestAnimationFrame(sample);
        window.activityStreamResult = () => {
          cancelAnimationFrame(frame);
          pending.disconnect();
          contents.disconnect();
          view.removeEventListener("scroll", seeScroll);
          return { ...report, widths: [...widths] };
        };
      }, { markSelector, popupSelector, transcriptSelector });
      const transcript = new AbortController();
      const started = performance.now();
      const stream = async () => {
        for (let i = 0; i < 220; i++) {
          const id = `main.stream-probe-${i}`;
          const ops = [["add", id, "main", activity, { id, k: "md", p: { text: `Report ${i}: Compare the saved export.\n\nThe checked headers match.` } }]];
          if (showingDetail) ops.push(["set", detailId, { log: `${log}\nStreaming log ${i}` }]);
          if (finishWork) {
            ops.push(["set", workId, { status: "done", took: 4300 }]);
            finishWork = false;
          }
          send(ops);
          await delay(Math.max(0, started + (i + 1) * 40 - performance.now()), undefined, { signal: transcript.signal });
        }
      };
      const exercise = async () => {
        if (!clickDuringStream) return;
        await reader.locator('[data-id="main.stream-probe-0"]').waitFor();
        await page.screenshot({ path: join(shots, "background-stream-list-light.png") });
        const watch = popup.getByRole("button", { name: /Watch the export checks/ });
        const output = popup.getByRole("region", { name: "Job output" });
        const back = popup.getByRole("button", { name: "Back to jobs" });
        for (let click = 0; click < 20; click++) {
          await watch.click();
          await popup.getByText("@pebble · watch", { exact: true }).waitFor();
          await output.getByText(/Streaming log \d+/, { exact: false }).waitFor();
          assert.ok(await output.evaluate(el => el.scrollHeight - el.clientHeight - el.scrollTop < 2), "the job output follows its end");
          if (click === 0) {
            // In the reported scene, a working block folded while the pointer was still on the detail.
            const work = reader.locator(".cb-work-head");
            await work.filter({ hasText: /^Working.*1 step/ }).waitFor();
            finishWork = true;
            await work.filter({ hasText: /^Worked.*4\.3s/ }).waitFor();
            assert.ok(await output.isVisible(), "folding the work block did not dismiss the job detail");
            await page.screenshot({ path: join(shots, "background-stream-detail-light.png") });
          }
          if (click === 19) await popup.getByRole("button", { name: "Stop job" }).click();
          await back.click();
          await watch.waitFor();
        }
        assert.equal(actions.filter(action => action.act === "click" && action.id === watchId).length, 20);
        assert.equal(actions.filter(action => action.act === "background.back").length, 20);
        assert.equal(actions.filter(action => action.act === "background.stop").length, 1);
        assert.ok(performance.now() - started < 8800, "all 20 clicks happened before the stream ended");
        console.log("Chromium: all 20 streamed clicks opened the selected job; Back and Stop sent their actions");
      };
      try {
        await Promise.all([stream(), exercise()]);
      } finally {
        transcript.abort();
      }
      await reader.getByText("Report 219: Compare the saved export.", { exact: true }).waitFor();
      const report = await page.evaluate(() => window.activityStreamResult());
      const closes = actions.filter(action => action.act === "background.open" && action.value === false).length;
      console.log(`Chromium: ${where}, 220 stream frames, ${closes} closes: ${JSON.stringify(report)}`);
      assert.ok(report.scrollBeforeFollow > 0, `${where}: a scroll notification preceded follow-to-end`);
      if (closes || report.cardGone || report.markGone || report.loading || report.maxMove > 1) failures.push(where);
      if (!closes && name === "running") {
        if (mode === "hover") {
          await popup.evaluate(card => {
            window.activityHoverClose = new Promise(resolve => {
              card.addEventListener("pointerleave", () => {
                const left = performance.now();
                const removed = new MutationObserver(() => {
                  if (card.isConnected) return;
                  removed.disconnect();
                  resolve(performance.now() - left);
                });
                removed.observe(card.parentElement, { childList: true });
              }, { once: true });
            });
          });
          await page.mouse.move(10, 10);
          await popup.waitFor({ state: "detached" });
          const waited = await page.evaluate(() => window.activityHoverClose);
          assert.ok(waited >= 150 && waited < 500, `leaving the hover popup closes after the 160 ms grace period (${waited} ms)`);
          return;
        }
        const close = async act => {
          await act();
          await popup.waitFor({ state: "detached" });
        };
        const pin = async () => { await mark.click(); await popup.getByRole("button").first().waitFor(); };
        await close(() => page.keyboard.press("Escape"));
        await pin();
        await close(() => page.mouse.click(10, 10));
        await pin();
        await close(() => mark.click());
        await pin();
        const viewBox = await viewport.boundingBox();
        await page.mouse.move(viewBox.x + viewBox.width - 40, viewBox.y + 40);
        await close(() => page.mouse.wheel(0, -1200));
        await reader.getByRole("button", { name: "Jump to end" }).click();
        await pin();
        const beforeRemoval = actions.length;
        await close(() => send([["del", jobs]]));
        assert.equal(actions.length, beforeRemoval, "removing the last job needs no close action");
      }
    }, "light", 1, {
      onConnect(socket) {
        send = ops => socket.send(Buffer.from(`\x1b_tsp;f;${JSON.stringify({ sf: open.sf, s: ++sequence, ops })}\x1b\\`));
      },
      onAction(action) {
        actions.push(action);
        const removeRows = () => rows.map(op => ["del", op[1]]);
        if (action.act === "background.open") {
          if (action.value) send([["set", jobs, { open: true, states: name === "completed" ? "pf" : states }], ...rows]);
          else if (name === "completed") send([["del", jobs]]);
          else send([["set", jobs, { open: false, states }], ...(showingDetail ? [["del", detailId]] : removeRows())]);
          showingDetail = false;
        } else if (action.act === "click" && action.id === watchId) {
          showingDetail = true;
          const firstClick = actions.filter(a => a.act === "click" && a.id === watchId).length === 1;
          const work = firstClick ? [["add", workId, "main", activity, { id: workId, k: "tool", p: {
            name: "Bash", target: "Check the saved export", status: "running", actor: { text: "pebble", seed: "pebble" },
          } }]] : [];
          send([...removeRows(), detail, ...work]);
        } else if (action.act === "background.back") {
          showingDetail = false;
          send([["del", detailId], ...rows]);
        }
      },
    });
  }
  assert.deepEqual(failures, [], "a following stream must not move, close or replace the background jobs list");
}
