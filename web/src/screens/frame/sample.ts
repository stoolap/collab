// The frame's sample: a made-up group, not a TSP recording. Every field the screen shows but TSP
// does not send today is named in NOT_IN_TSP, with what TSP has instead; 1957 starts from that list.
import type { DiffLine, StepState } from "../../core";

/** `doing`: what the member does now, in the recording's words ("asks you"); it replaces the state's word. */
export interface Person { name: string; role: string; state: "working" | "waits" | "stopped" | "idle"; doing?: string }

export interface Criterion {
  text: string;
  /** What the reviewer checked for it; null when no review checks it. */
  checked: string | null;
}

export interface ChangedFile { path: string; state: "modified" | "added" | "deleted"; lines: DiffLine[] }

interface Base { id: number; task?: number; title: string; by: string; at: string }
export interface Delivery extends Base { type: "delivery"; reviewer: string; criteria: Criterion[]; note: string; outside?: string; files: ChangedFile[] }
export interface Plan extends Base { type: "plan"; body: string }
export interface Permission extends Base { type: "permission"; target: string; reason: string }
export type Decision = Delivery | Plan | Permission;

export interface TaskLine { id: number | null; title: string; kind?: "Plan"; state: string; steps: StepState[]; forYou: number; members: string[] }

export interface Sample {
  group: string;
  day: string;
  people: Person[];
  away: { from: string; to: string; finished: number[]; merged: number[]; stopped: string[] };
  tasks: TaskLine[];
  decisions: Decision[];
  draft: string;
  foot: { connection: string; main: string; mainAt: string; costToday: string; lastEvent: string };
}

/** Fields drawn here that TSP does not carry today, by path, with what it has instead. */
export const NOT_IN_TSP: Record<string, string> = {
  "people[].state": "TSP draws the members' tray as cards with text; no state field per member",
  "people[].role": "the tray card has the member's name, what it does and its task; no role",
  "away": "nothing: collab has no 'while you were away' summary",
  "tasks[].steps": "the board is text lines (open, claimed, in review, done); no steps",
  "tasks[].forYou": "nothing: counted from the board's text today",
  "decisions[] (as a list)": "TSP has the permission ask and the review button row; no list of what waits",
  "delivery.criteria[].checked": "the task's accept lines and the review's checked lines come apart; which line checks which criterion is not sent",
  "delivery.outside": "only inside the reviewer's note text",
  "delivery.files": "Tern's Diff panel per task, not with the decision",
  "plan.body": "a plan is a post's markdown; no plan object",
  "permission.reason": "the tool card's line has the command; no separate reason",
  "foot.costToday": "nothing in TSP; collab's footer in the terminal has it",
  "foot.main": "nothing in TSP",
};

/** Numbers diff lines from the hunk's start. */
function hunk(oldAt: number, newAt: number, rows: [DiffLine["kind"], string][]): DiffLine[] {
  let o = oldAt, n = newAt;
  const head: DiffLine = { kind: "hunk", text: `@@ -${oldAt},${rows.filter((r) => r[0] !== "add").length} +${newAt},${rows.filter((r) => r[0] !== "del").length} @@` };
  return [head, ...rows.map(([kind, text]): DiffLine => {
    if (kind === "add") return { kind, new: n++, text };
    if (kind === "del") return { kind, old: o++, text };
    return { kind, old: o++, new: n++, text };
  })];
}

export const sample: Sample = {
  group: "Paper Kite",
  day: "2030-04-06",
  people: [
    { name: "cedar", role: "writer", state: "working" },
    { name: "finch", role: "reviewer", state: "idle" },
    { name: "moss", role: "advisor", state: "waits" },
    { name: "pebble", role: "writer", state: "stopped" },
    { name: "juniper", role: "writer", state: "working" },
    { name: "reed", role: "writer", state: "idle" },
    { name: "wren", role: "reviewer", state: "idle" },
  ],
  away: { from: "09:07", to: "09:15", finished: [41, 43], merged: [41], stopped: ["pebble"] },
  tasks: [
    { id: 41, title: "Keep the export headers stable", state: "Merged", steps: ["done", "done", "done", "done", "done"], forYou: 0, members: ["cedar", "finch"] },
    { id: 42, title: "Verify the offline queue", state: "Working", steps: ["done", "now", "todo", "todo", "todo"], forYou: 1, members: ["pebble"] },
    { id: null, kind: "Plan", title: "Verify the offline queue without changing it", state: "Your approval", steps: ["done", "you", "todo"], forYou: 1, members: ["moss"] },
    { id: 43, title: "Preview the saved report", state: "Review", steps: ["done", "done", "done", "you", "todo"], forYou: 1, members: ["cedar", "finch"] },
  ],
  decisions: [
    {
      type: "delivery", id: 43, task: 43, title: "Preview the saved report", by: "finch", at: "09:13", reviewer: "finch",
      criteria: [
        { text: "The preview shows the report header.", checked: "The header is visible in the non-empty sample." },
        { text: "An empty report keeps the preview readable.", checked: null },
        { text: "The report file does not change.", checked: "The saved report is byte-for-byte unchanged." },
      ],
      note: "Added a preview for both sample reports. The generator is unchanged.",
      outside: "The new title is unrelated to the preview. I kept it visible for the operator to judge.",
      files: [
        {
          path: "demo/report.ts", state: "modified", lines: hunk(1, 1, [
            ["ctx", "import { readReport } from \"./read\";"],
            ["del", "export function show(report: Report) {"],
            ["add", "export function show(report: Report, opts: { preview?: boolean } = {}) {"],
            ["ctx", "  const rows = report.rows;"],
            ["add", "  if (opts.preview && rows.length === 0) return header(report);"],
            ["ctx", "  return rows.map(format);"],
            ["ctx", "}"],
          ]),
        },
        {
          path: "demo/report.test.ts", state: "modified", lines: hunk(12, 12, [
            ["ctx", "test(\"a report shows its rows\", () => {"],
            ["ctx", "  expect(show(sample)).toHaveLength(3);"],
            ["ctx", "});"],
            ["add", "test(\"an empty report's preview keeps its header\", () => {"],
            ["add", "  expect(show(empty, { preview: true })).toEqual([\"Date · Amount\"]);"],
            ["add", "});"],
          ]),
        },
        { path: "demo/fixtures/preview.txt", state: "added", lines: hunk(0, 1, [["add", "Date · Amount"], ["add", "(no rows)"]]) },
        { path: "demo/fixtures/legacy.txt", state: "deleted", lines: hunk(1, 0, [["del", "legacy 1 snapshot without the fixture origin"], ["del", "legacy 2 snapshot without the fixture origin"]]) },
      ],
    },
    {
      type: "plan", id: 127, task: 42, title: "Verify the offline queue without changing it", by: "moss", at: "09:06",
      body: [
        "# Outcome",
        "",
        "Show that two fixture batches keep their order after reconnect. Keep the existing queue implementation and deployment settings.",
        "",
        "# Inputs",
        "",
        "| Fixture | What it represents | Expected |",
        "| --- | --- | --- |",
        "| Baseline | Two ordered batches | First batch stays first |",
        "| Empty | Header but no entries | No queue replay |",
        "| Broken | Entries without a header | Explicit error |",
        "",
        "# Steps",
        "",
        "1. Record the baseline: run only the offline comparison, without writes to the queue.",
        "2. Check the empty and the broken fixture the same way.",
        "3. Replay the first batch, simulate a reconnect, replay the second.",
        "4. Compare the two runs and stop at the first mismatch; leave the input intact.",
      ].join("\n"),
    },
    {
      type: "permission", id: 131, task: 42, title: "Run the fixture comparison", by: "cedar", at: "09:14",
      target: "fixture-check demo/fixtures/queue.json", reason: "The comparison tool needs permission to run.",
    },
  ],
  draft: "@moss Keep the queue comparison separate from deployment.",
  foot: { connection: "Sample · no connection", main: "demo-41", mainAt: "09:09", costToday: "$4.82", lastEvent: "09:15 UTC" },
};

/** One more decision, for the test and the page's "new work arrives" button. */
export const arriving: Permission = {
  type: "permission", id: 140, task: 43, title: "Open the saved report", by: "juniper", at: "09:16",
  target: "cat demo/fixtures/reports.txt", reason: "Read the saved report to compare it.",
};
