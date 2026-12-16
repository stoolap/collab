import { useState, type ReactNode } from "react";
import { Button, Card, Choices, Code, Composer, Diff, Group, Markdown, Member, Popover, Row, Status, Steps, type DiffLine, type Suggestion } from "../../core";

/* The catalog: every core component in each state that applies to it, with sample words only. */

const LONG = "Verify that the offline queue keeps the order of every batch across reconnects without changing how deployment works";
const MD = [
  "The **header** test is missing; see `report.test.ts` and [the plan](https://example.com/plan).",
  "",
  "- first point",
  "- second point with *emphasis*",
  "",
  "```ts",
  "const total = rows.reduce((a, r) => a + r.size, 0);",
  "```",
  "",
  "| Case | Result |",
  "| --- | --- |",
  "| empty | passes |",
  "",
  "Türkçe: çğıöşü ÇĞİÖŞÜ · marks ✓ ✗ → ← · <script>alert(1)</script> · [bad](javascript:alert(1)) · ![a remote image](https://example.com/x.png)",
].join("\n");
const DIFF: DiffLine[] = [
  { kind: "hunk", text: "@@ -1,4 +1,4 @@" },
  { kind: "ctx", old: 1, new: 1, text: "export function preview(report) {" },
  { kind: "del", old: 2, text: "  return report.rows.slice(0, 5);", marks: [[29, 30]] },
  { kind: "add", new: 2, text: "  return report.rows.slice(0, 10);", marks: [[29, 31]] },
  { kind: "add", new: 3, text: "  // " + LONG },
  { kind: "ctx", old: 3, new: 4, text: "}" },
];

function State({ name, children }: { name: string; children: ReactNode }) {
  return (
    <div className="cat-state">
      <div className="cat-name">{name}</div>
      <div className="cat-show">{children}</div>
    </div>
  );
}

function Section({ title, children }: { title: string; children: ReactNode }) {
  return (
    <section className="cat-section" aria-label={title}>
      <h2>{title}</h2>
      <div className="cat-grid">{children}</div>
    </section>
  );
}

function ComposerDemo({ initial = "", ...rest }: { initial?: string; busy?: boolean; disabled?: boolean; error?: string; to?: ReactNode }) {
  const [v, setV] = useState(initial);
  const [sent, setSent] = useState<string[]>([]);
  return (
    <div className="cat-stack">
      <Composer value={v} onChange={setV} onSend={(x) => { setSent([...sent, x]); setV(""); }} placeholder="Write to the group · @ a member · # a task" suggest={suggest} {...rest} />
      {sent.length ? <div className="cat-note" aria-live="polite">Sent: {sent.join(" · ")}</div> : null}
    </div>
  );
}

function ChoicesDemo({ disabled }: { disabled?: boolean }) {
  const [v, setV] = useState("offline");
  return (
    <Choices
      label="Which queue should the fixture represent?"
      value={v}
      onValueChange={setV}
      disabled={disabled}
      choices={[
        { value: "offline", label: "Offline queue", detail: "The batch waits until the link is back" },
        { value: "reconnect", label: "Reconnect queue" },
        { value: "long", label: LONG },
        { value: "none", label: "None of these", disabled: true },
      ]}
    />
  );
}

function PathDemo() {
  const [opened, setOpened] = useState("");
  return (
    <div className="cat-stack">
      <Markdown source="The change is in [src/tui/render.rs](src/tui/render.rs); without onOpen [this path](src/main.rs) would be text." onOpen={setOpened} />
      {opened ? <div className="cat-note" aria-live="polite">Opened: {opened}</div> : null}
    </div>
  );
}

const MEMBERS = [["cedar", "writer"], ["finch", "reviewer"], ["moss", "advisor"], ["pebble", "writer"]];
const TASKS = [["41", "Keep the export headers stable"], ["42", "Verify the offline queue"], ["43", "Preview the saved report"]];
const suggest = (trigger: "@" | "#", q: string): Suggestion[] =>
  trigger === "@"
    ? MEMBERS.filter(([n]) => n.startsWith(q.toLowerCase())).map(([n, r], i) => ({ id: n, label: <Member name={n} colour={i} />, detail: r, insert: "@" + n }))
    : TASKS.filter(([n, t]) => n.startsWith(q) || t.toLowerCase().includes(q.toLowerCase())).map(([n, t]) => ({ id: n, label: <span className="c-mono">#{n}</span>, detail: t, insert: "#" + n }));

function PopoverOpen() {
  const [open, setOpen] = useState(true);
  return (
    <Popover label="Members" open={open} onOpenChange={setOpen} trigger={<Button>Members</Button>}>
      <Member name="cedar" role="writer" />
      <Member name="finch" role="reviewer" colour={1} />
    </Popover>
  );
}

function All() {
  const [row, setRow] = useState(1);
  return (
    <>
      <Section title="Button">
        <State name="default"><Button>Open on the desk</Button></State>
        <State name="primary"><Button variant="primary">Approve</Button></State>
        <State name="quiet"><Button variant="quiet">Cancel</Button></State>
        <State name="small"><Button size="small">Rerun</Button></State>
        <State name="hover"><Button data-force="hover">Send back</Button></State>
        <State name="focus"><Button data-force="focus">Send back</Button></State>
        <State name="pressed"><Button data-force="pressed">Send back</Button></State>
        <State name="disabled"><Button disabled>Approve</Button></State>
        <State name="busy"><Button variant="primary" busy>Approving</Button></State>
        <State name="long text"><Button>{LONG}</Button></State>
      </Section>

      <Section title="Status mark">
        <State name="working"><Status tone="working">working</Status></State>
        <State name="waits"><Status tone="wait">waits for you</Status></State>
        <State name="done"><Status tone="ok">merged</Status></State>
        <State name="failed"><Status tone="bad">stopped</Status></State>
        <State name="idle"><Status tone="idle">idle</Status></State>
      </Section>

      <Section title="Steps">
        <State name="working"><span className="cat-narrow"><Steps steps={["done", "now", "todo", "todo", "todo"]} label="Working, step 2 of 5" /></span></State>
        <State name="waits for you"><span className="cat-narrow"><Steps steps={["done", "done", "you", "todo"]} label="Your approval, step 3 of 4" /></span></State>
        <State name="failed"><span className="cat-narrow"><Steps steps={["done", "bad", "todo"]} label="Stopped, step 2 of 3" /></span></State>
        <State name="done"><span className="cat-narrow"><Steps steps={["done", "done", "done"]} label="Merged" /></span></State>
      </Section>

      <Section title="Member name">
        <State name="name and role"><Member name="cedar" role="writer" colour={0} /></State>
        <State name="other colours"><span className="cat-row"><Member name="finch" colour={1} /><Member name="moss" colour={2} /><Member name="pebble" colour={3} /></span></State>
        <State name="square only"><Member name="cedar" compact /></State>
        <State name="Turkish initial"><Member name="ılgın" role="reviewer" colour={1} /></State>
        <State name="long name"><span className="cat-narrow"><Member name="a-member-with-a-very-long-generated-name" role="advisor" colour={2} /></span></State>
      </Section>

      <Section title="Card">
        <State name="question"><Card kind="Question" end="new" title="Which empty state is easier to understand?" actions={<Button>Open on the desk</Button>}>No reports yet · Start by creating a report · None of these</Card></State>
        <State name="open on the desk"><Card kind="Review" current title="Preview the saved report" actions={<Button>Open on the desk</Button>} /></State>
        <State name="answered"><Card kind="Poll" end="answered" answered title="Which queue should the fixture represent?">You chose Offline queue</Card></State>
        <State name="error"><Card kind={<Status tone="bad">Write failed</Status>} title="demo/preview.ts"><Code code="EACCES: permission denied, open 'demo/preview.ts'" /></Card></State>
        <State name="empty"><Card kind="Write demo/preview.ts" end="writing · 0 lines" /></State>
        <State name="long text"><Card kind="Plan" title={LONG}>{LONG} {LONG}</Card></State>
      </Section>

      <Section title="List row">
        <State name="rows">
          <div className="cat-list">
            {["Keep the export headers stable", "Verify the offline queue", LONG].map((t, i) => (
              <Row key={i} lead={<span className="c-mono">#{41 + i}</span>} title={t} body={<Steps steps={i === 1 ? ["done", "now", "todo", "todo", "todo"] : ["done", "done", "done", "done", "done"]} label={i === 1 ? "Working, step 2 of 5" : "Merged, step 5 of 5"} />} meta={i === 1 ? "Working" : "Merged"} metaEnd={i === 1 ? <Status tone="wait">1 for you</Status> : null} selected={row === i} onSelect={() => setRow(i)} />
            ))}
          </div>
        </State>
        <State name="hover"><Row title="All talk" meta="129 events" metaEnd="7 members" force="hover" /></State>
        <State name="disabled"><Row title="Archived task" meta="Closed" disabled /></State>
      </Section>

      <Section title="Text (markdown)">
        <State name="member text"><Markdown source={MD} /></State>
        <State name="a path, with onOpen"><PathDemo /></State>
        <State name="empty"><Markdown source="" /></State>
        <State name="long word"><Markdown source={"a".repeat(160)} /></State>
      </Section>

      <Section title="Code">
        <State name="block"><Code code={"cargo nextest run\n  1947 tests passed"} label="Command" /></State>
        <State name="long line"><Code code={"/home/user/project/" + LONG.replaceAll(" ", "/")} /></State>
        <State name="empty"><Code code="" /></State>
      </Section>

      <Section title="Diff">
        <State name="changed words"><Diff label="report.ts" lines={DIFF} /></State>
        <State name="empty"><Diff label="nothing" lines={[]} /></State>
      </Section>

      <Section title="Folded group">
        <State name="closed"><Group summary="5 tool calls" count="09:12–09:14"><span>Read report.ts</span></Group></State>
        <State name="open"><Group summary="3 tool calls" count="09:15" defaultOpen><span>Read report.ts</span><span>Edit report.ts</span><span>Run cargo nextest run</span></Group></State>
        <State name="long text"><Group summary={LONG}><span>{LONG}</span></Group></State>
      </Section>

      <Section title="Popover">
        <State name="closed"><Popover label="Appearance" trigger={<Button>Appearance</Button>}><span>Theme and font</span></Popover></State>
        <State name="open"><PopoverOpen /></State>
      </Section>

      <Section title="Choice list">
        <State name="choices"><ChoicesDemo /></State>
        <State name="disabled"><ChoicesDemo disabled /></State>
      </Section>

      <Section title="Composer">
        <State name="empty"><ComposerDemo /></State>
        <State name="with text and a recipient"><ComposerDemo initial="Keep the queue comparison separate from deployment." to={<Member name="moss" colour={2} />} /></State>
        <State name="sending"><ComposerDemo initial="Rerun the header test" busy /></State>
        <State name="error"><ComposerDemo initial="Rerun the header test" error="Not sent: the group is not running. Your text is kept." /></State>
        <State name="disabled"><ComposerDemo disabled /></State>
        <State name="long text"><ComposerDemo initial={LONG + "\n" + LONG} /></State>
      </Section>
    </>
  );
}

export function Catalog({ theme, onTheme, alt }: { theme: string; onTheme: (t: string) => void; alt: boolean }) {
  return (
    <div className="c-root cat">
      <header className="cat-head">
        <h1>Core components</h1>
        <span className="cat-note">{alt ? "second values file" : "values.ts"}</span>
        <label className="cat-pick">
          Theme
          <select value={theme} onChange={(ev) => onTheme(ev.target.value)}>
            <option value="system">System</option>
            <option value="github-light">GitHub Light</option>
            <option value="github-dark">GitHub Dark</option>
          </select>
        </label>
      </header>
      <main>
        <All />
        <section className="cat-section" aria-label="At 360 px">
          <h2>At 360 px</h2>
          <div className="cat-phone">
            <Card kind="Question" title={LONG} actions={<Button>Open on the desk</Button>}>No reports yet · Start by creating a report</Card>
            <Row title={LONG} meta="Working" metaEnd={<Status tone="wait">1 for you</Status>} />
            <Diff label="narrow diff" lines={DIFF} />
            <ComposerDemo initial={LONG} />
          </div>
        </section>
      </main>
    </div>
  );
}
