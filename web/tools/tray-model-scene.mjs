import { readFile } from "node:fs/promises";

export async function trayModelScene(longCount = 2) {
  const records = (await readFile(new URL("../fixtures/dock.jsonl", import.meta.url), "utf8"))
    .trim().split("\n").map(JSON.parse).filter(record => record.verb !== "x");
  const ops = records.find(record => record.verb === "f").body.ops;
  const dock = ops.find(op => op[4]?.id === "dock")[4];
  const tray = dock.c.find(node => node.p.role === "omp.tray");
  tray.c = tray.c.filter(node => node.p.role === "omp.tray.card").slice(0, 6);
  tray.c.forEach((card, i) => {
    const meta = card.c.find(node => node.p.role === "omp.tray.meta");
    const runs = meta.c.find(node => node.p.role === "omp.tray.runs");
    runs.p.title = runs.c[0].p.text = i < longCount ? `research-model-${i + 1}-extended` : "gpt";
    meta.c = meta.c.filter(node => node.p.role !== "omp.tray.model");
    meta.c.unshift({ id: `${meta.id}.task`, k: "text", p: { role: "omp.tray.model", wrap: "none", shrink: 0, text: `#${2390 + i}` } });
    card.p.status = "done";
  });
  const main = ops.find(op => op[4]?.id === "main")[4];
  main.c = Array.from({ length: 300 }, (_, i) => ({ id: `line.${i}`, k: "text", p: {
    text: `${i + 1}. ${"A line in the conversation wraps when there is less space. ".repeat(4)}`,
  } }));
  return records;
}
