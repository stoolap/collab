// @vitest-environment jsdom
import { readdirSync, readFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { act, render } from "@testing-library/react";
import { expect, test } from "vitest";
import { mountTsp } from "../tsp";
import { faceStyle, Icon, initialsOf, Keys, pixelMark, seedHue, toolIcon } from "../tsp/kinds/symbols";

test("an avatar takes Tern's hue for its seed and numbered names keep their number", () => {
  // the hues Tern 0.9.60 draws for these seeds
  expect(["astra", "web1", "web2", "web3", "şule"].map(seedHue)).toEqual([150, 280, 97, 278, 355]);
  // Two-, three- and four-byte characters hash the bytes TextEncoder gives.
  for (const seed of ["çağrı", "日本", "🦀x"]) {
    let hash = 0x811c9dc5;
    for (const byte of new TextEncoder().encode(seed)) hash = Math.imul(hash ^ byte, 0x01000193);
    expect(seedHue(seed), seed).toBe((hash >>> 0) % 360);
  }
  expect(["web1", "web12", "Robin", " ş u le", "a", "a1", "42", "7up", ""].map(initialsOf))
    .toEqual(["w1", "w2", "Ro", "şu", "a", "a1", "42", "7u", ""]);
});

test("Steer draws the turn arrow, also under the name older Rust frames send", () => {
  const { container } = render(<><Icon name="steer" /><Icon name="steering" /></>);
  const [steer, steering] = [...container.querySelectorAll("svg")].map(svg => svg.innerHTML);
  expect(steer).toBeTruthy();
  expect(steering).toBe(steer);
});

test("five seeds keep their own balanced, mirrored grids", () => {
  const seeds = ["astra", "web1", "web2", "claude", "şule"];
  const { container } = render(<>{seeds.map(seed => <span key={seed}>{pixelMark({ variant: "pixel", seed })}</span>)}</>);
  const grids = [...container.querySelectorAll("path")].map(path => {
    const cells = new Set([...path.getAttribute("d")!.matchAll(/M(\d) (\d)h1v1h-1z/g)].map(([, x, y]) => `${x}${y}`));
    expect(cells.size).toBeGreaterThanOrEqual(9);
    expect(cells.size).toBeLessThanOrEqual(16);
    const rows = Array.from({ length: 5 }, (_, y) => Array.from({ length: 5 }, (_, x) => Number(cells.has(`${x}${y}`))));
    for (const row of rows) expect(row).toEqual([...row].reverse());
    return rows.map(row => row.join("")).join("/");
  });
  expect(grids).toEqual([
    "10101/00000/10101/00000/11111", "00000/00100/11111/11111/01110", "10001/11011/01010/01010/11111",
    "11111/01010/00100/01010/00000", "11011/10001/10101/10001/00000",
  ]);
});

test("a face keeps Tern's hue and reads at 4.5:1: light hues take dark ink, the others the smallest shift", () => {
  // astra 150 is green: dark ink, no shift. web1 280 is violet: neither ink reads on both stops, so white ink takes both stops 5 points darker.
  expect(faceStyle("astra")).toEqual({ "--av-h": 150, "--av-l": "0%", "--av-ink": "rgb(26 26 26)" });
  expect(faceStyle("web1")).toEqual({ "--av-h": 280, "--av-l": "-5%" });
  expect(faceStyle("web1")).toBe(faceStyle("web1"));
});

test("on every hue the initials keep 4.5:1 against both gradient stops, as the browser paints them in 8 bits", () => {
  // theme.css: hsl(h 70% 62%+l) to hsl(h+28 68% 48%+l), the ink white unless --av-ink names one
  const hsl = (h: number, s: number, l: number) => {
    const a = s / 100 * Math.min(l / 100, 1 - l / 100);
    const f = (n: number) => { const k = (n + h / 30) % 12; return l / 100 - a * Math.max(-1, Math.min(k - 3, 9 - k, 1)); };
    return [f(0), f(8), f(4)].map(v => Math.round(v * 255));
  };
  const lum = (rgb: number[]) => rgb.map(v => v / 255).map(v => v <= 0.03928 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4)
    .reduce((sum, v, i) => sum + v * [0.2126, 0.7152, 0.0722][i], 0);
  const ratio = (a: number[], b: number[]) => (Math.max(lum(a), lum(b)) + 0.05) / (Math.min(lum(a), lum(b)) + 0.05);
  const seeds = new Map<number, string>();
  for (let i = 0; seeds.size < 360; i++) if (!seeds.has(seedHue(`s${i}`))) seeds.set(seedHue(`s${i}`), `s${i}`);
  const low = [...seeds.values()].flatMap(seed => {
    const face = faceStyle(seed) as Record<string, string | number>;
    const [h, l] = [Number(face["--av-h"]), parseFloat(String(face["--av-l"]))];
    const ink = String(face["--av-ink"] ?? "rgb(255 255 255)").match(/\d+/g)!.map(Number);
    const worst = Math.min(ratio(ink, hsl(h, 70, 62 + l)), ratio(ink, hsl(h + 28, 68, 48 + l)));
    return worst < 4.5 ? [`${h}: ${worst.toFixed(3)}`] : [];
  });
  expect(low).toEqual([]);
});

test("keycaps and icons work without a TSP node or a platform mapping", () => {
  const view = render(<><Keys keys={["Control", "alternate", 55, "shift", "f5", "x"]} /><Icon name="status.error" /></>);
  expect(view.getByRole("img", { name: "Control alternate Shift F5 X" }).textContent).toBe("⌃alternate⇧F5X");
  const alias = view.container.querySelector("svg")?.outerHTML;
  expect(alias).toContain('stroke="currentColor"');
  view.rerender(<><Keys keys="cmd+F" /><Icon name="x" /><Icon name="constructor" /></>);
  expect(view.getByRole("img", { name: "Command F" }).textContent).toBe("⌘F");
  expect([...view.container.querySelectorAll("svg")].map(svg => svg.outerHTML)).toEqual([alias]);
});

test("a model provider's id draws its filled mark, and an avatar without one keeps its initials", () => {
  const marks = ["provider:anthropic", "provider-openai", "provider:Google"].map(name => Icon({ name }));
  expect(marks.every(Boolean)).toBe(true);
  expect(new Set(marks).size).toBe(3);
  expect([Icon({ name: "provider:no-such-provider" }), Icon({ name: "provider:" }), Icon({ name: "anthropic" })]).toEqual([null, null, null]);
  const { container } = render(<>
    <span data-name="mark">{Icon({ name: "provider:openai" })}</span>
    <span data-name="glyph"><Icon name="search" /></span>
  </>);
  const svg = (name: string) => container.querySelector(`[data-name="${name}"] svg`)!;
  expect([svg("mark").getAttribute("fill"), svg("mark").querySelector("path")!.getAttribute("fill")]).toEqual([null, "currentColor"]);
  expect(svg("glyph").getAttribute("stroke")).toBe("currentColor");

  const host = document.createElement("main");
  const tsp = mountTsp(host, { send: () => {} });
  const out = (verb: string, body: unknown) => tsp.accept({ dir: "out", verb, body });
  const mark = (text: string, icon: string) => ({ text, icon });
  act(() => {
    out("q", { q: "hello", v: [1] });
    out("o", { id: "s" });
    out("f", { sf: "s", s: 1, ops: [["add", "main", "s", null, { id: "main", k: "col", c: [
      { id: "claude", k: "avatar", p: mark("opus", "provider:anthropic") },
      { id: "local", k: "avatar", p: mark("local", "provider:no-such-provider") },
      { id: "models", k: "picker", p: { title: "Model", items: [
        { id: "opus", label: "anthropic/claude-opus-5-5", mark: mark("opus", "provider:anthropic") },
        { id: "local", label: "local/model", mark: mark("local", "provider:no-such-provider") },
      ] } },
    ] }]] });
  });
  const shadow = host.firstElementChild!.shadowRoot!;
  const face = (id: string) => shadow.querySelector(`[data-id="${id}"] .av-face`)!;
  const rows = [...shadow.querySelectorAll('[data-id="models"] .cb-picker-mark')];
  // a provider with no mark of its own falls back to the name's initials, in an avatar and a picker row
  expect([face("claude"), face("local"), ...rows].map(el => [!!el.querySelector("svg.brand"), el.textContent]))
    .toEqual([[true, ""], [false, "LO"], [true, ""], [false, "lo"]]);
});

test("the shared control glyphs have distinct decorative paths", () => {
  const names = ["repeat", "file", "chev", "bold", "italic", "link"];
  const { container } = render(<>{names.map(name => <Icon key={name} name={name} />)}</>);
  const paths = [...container.querySelectorAll('svg[aria-hidden="true"]')].map(svg => svg.innerHTML);
  expect(paths).toHaveLength(names.length);
  expect(paths.every(Boolean)).toBe(true);
  expect(new Set(paths).size).toBe(names.length);
});

test("reuses the immutable drawing when an icon or its alias repeats", () => {
  const icon = Icon({ name: "git-branch" });
  expect(icon).not.toBeNull();
  expect(Icon({ name: "branch" })).toBe(icon);
  expect(Icon({ name: "git-branch" })).toBe(icon);
});

test.each([
  ["bash", "square-terminal"], ["shell", "square-terminal"], ["read", "file-text"], ["write", "file-plus"],
  ["edit", "pen"], ["grep", "search"], ["glob", "search"], ["search", "search"], ["find", "sparkle"], ["ls", "folder"],
  ["web", "globe"], ["fetch", "globe"], ["browser", "globe"], ["todo", "list-checks"], ["task", "users"],
  ["eval", "code"], ["python", "python"], ["lsp", "braces"], ["proc", "activity"], ["image", "image"],
  ["memory", "brain"], ["skill", "zap"], ["git", "plug"], ["collab", "plug"], ["constructor", "plug"],
  ["deploy", "plug"], [undefined, "plug"],
])("uses Tern's tool glyph for %s", (name, glyph) => {
  expect(toolIcon(name)).toBe(glyph);
  expect(Icon({ name: glyph })).not.toBeNull();
});

test("existing, emitted, and recorded icon names have a drawing", () => {
  const names = new Set([
    // Public names and aliases, independent of the package that draws them.
    "activity", "braces", "file-plus", "file-text", "globe", "file-archive", "file-code", "file-cog", "file-image", "file-lock",
    "file-music", "file-play", "file-terminal", "plug", "python", "square-terminal", "zap", "chevron-down", "chevron-left",
    "chevron-right", "chevron-up", "columns", "diff", "funnel-x", "git-commit", "git-pull-request", "lines", "minus", "pause", "pen", "plus",
    "bell", "bold", "brain", "branch", "check", "chev", "clock", "copy", "cpu", "corner-down-right", "eye", "file", "folder", "gauge",
    "history", "inbox", "info", "italic", "link", "list", "list-checks", "message", "open", "repeat", "search", "send", "server",
    "sliders", "sparkle", "square", "terminal", "user", "users", "warn", "x", "x-circle", "success", "done", "error", "failed", "warning",
    "pending", "time", "git-branch", "git", "host", "agent", "agents", "session", "bash", "shell", "settings", "interaction", "memory",
    "sparkles", "thinking", "model", "advisor", "tasks", "plan", "path", "providers",
    // Extra names from computed Rust values: copy rows, reference chips, and notices.
    "code", "commit", "circle-dot", "help", "reply", "note", "download",
    // Local controls and the placeholder for an image that has not arrived.
    "lock", "image",
    // The model providers' marks that harness.rs, claude.rs and antigravity.rs name.
    "provider:anthropic", "provider:openai", "provider:google",
  ]);
  const rust = process.env.COLLAB_WEB_RUST_SRC ?? resolve("../src");
  const files = (dir: string, pattern: RegExp) => readdirSync(dir, { recursive: true, withFileTypes: true })
    .filter(entry => entry.isFile() && pattern.test(entry.name))
    .map(entry => readFileSync(join(entry.parentPath, entry.name), "utf8"));
  for (const source of files(rust, /\.rs$/)) {
    const literalIcon = /(?:\bicon\s*\(|\.prop\(\s*"icon"\s*,|\.icon\s*=\s*Some\()\s*"([\w.:-]+)"/g;
    for (const [, name] of source.matchAll(literalIcon)) names.add(name);
  }
  function inspect(value: unknown) {
    if (!value || typeof value !== "object") return;
    const node = value as { k?: unknown; p?: { name?: unknown }; icon?: unknown };
    for (const name of [node.icon, node.k === "icon" ? node.p?.name : undefined]) {
      if (typeof name === "string" && name) names.add(name);
    }
    for (const child of Object.values(value)) inspect(child);
  }
  for (const source of files(resolve("fixtures"), /\.jsonl$/)) {
    for (const line of source.trim().split("\n")) inspect(JSON.parse(line));
  }
  // The fixtures exercise unknown names and a provider without a mark.
  const absent = ["no-such-icon", "provider:no-such-provider"];
  const { container } = render(<>{[...new Set([...names, ...absent])].sort().map(name => <span key={name} data-name={name}><Icon name={name} /></span>)}</>);
  expect([...container.children].filter(node => Boolean(node.querySelector("svg > :is(path, circle)")) === absent.includes(node.getAttribute("data-name")!))
    .map(node => node.getAttribute("data-name"))).toEqual([]);
  const glyphs = [...container.querySelectorAll("svg.ico:not(.brand)")];
  expect(glyphs.every(svg => svg.getAttribute("stroke") === "currentColor" && svg.getAttribute("stroke-width") === "1.75")).toBe(true);
  expect(container.querySelector("svg.ico:not(.brand) > :is([stroke], [stroke-width], [key])")).toBeNull();
  expect(container.querySelector('[data-name="minus"] path')?.getAttribute("stroke-linecap")).toBe("round");
});

test("the framework registers symbols, preserves common attrs and keeps the avatar seed stable on rename", () => {
  const host = document.createElement("main");
  const sent: unknown[] = [];
  const tsp = mountTsp(host, { send: message => sent.push(message.body) });
  const out = (verb: string, body: unknown) => tsp.accept({ dir: "out", verb, body });
  const frame = (s: number, ops: unknown[]) => out("f", { sf: "s", s, ops });
  act(() => {
    out("q", { q: "hello", v: [1] });
    out("o", { id: "s" });
    frame(1, [["add", "main", "s", null, { id: "main", k: "col", c: [
      { id: "badge", k: "badge", p: { text: "passed", tone: "success" } },
      { id: "kbd", k: "kbd", p: { keys: ["ctrl", "r"], aria: "Replay", title: "Replay" } },
      { id: "icon", k: "icon", p: { name: "unlisted" } },
      { id: "avatar", k: "avatar", p: { text: " ş u le", seed: "same", size: "sm", status: "pending" } },
    ] }]]);
  });
  const shadow = host.firstElementChild!.shadowRoot!;
  const node = (id: string) => shadow.querySelector<HTMLElement>(`[data-id="${id}"]`)!;
  expect(sent[0]).toMatchObject({ r: "hello", kinds: expect.arrayContaining(["badge", "kbd", "icon", "avatar"]) });
  expect(node("badge").outerHTML).toBe('<span class="cb cb-badge" data-id="badge" data-tone="success">passed</span>');
  expect(node("kbd").getAttribute("aria-label")).toBe("Replay");
  expect(node("kbd").hasAttribute("role")).toBe(false);
  expect(node("icon").outerHTML).toBe('<span class="cb cb-icon" data-id="icon" aria-hidden="true"></span>');
  const face = () => node("avatar").querySelector<HTMLElement>(".av-face")!;
  const hue = face().style.getPropertyValue("--av-h");
  expect(hue).not.toBe("");
  expect(face().textContent).toBe("ŞU");
  expect(node("avatar").querySelector('.av-dot[data-tone="pending"]')).not.toBeNull();
  act(() => frame(2, [["set", "avatar", { text: "Robin", variant: "square" }]]));
  expect(face().textContent).toBe("Ro");
  expect(face().style.getPropertyValue("--av-h")).toBe(hue);
  expect(node("avatar").getAttribute("aria-label")).toBe("Robin");
  act(() => tsp.dispose());
});

test("only marked member faces and picker rows share the grid, palette and fallback", () => {
  const host = document.createElement("main");
  const tsp = mountTsp(host, { send: () => {} });
  const out = (verb: string, body: unknown) => tsp.accept({ dir: "out", verb, body });
  const member = { text: "Şule", seed: "şule", variant: "pixel" };
  act(() => {
    out("q", { q: "hello", v: [1] });
    out("o", { id: "s" });
    out("f", { sf: "s", s: 1, ops: [["add", "main", "s", null, { id: "main", k: "col", c: [
      { id: "face", k: "avatar", p: { ...member, palette: 3, status: "success" } },
      { id: "fallback", k: "avatar", p: member },
      { id: "old", k: "avatar", p: { ...member, variant: undefined } },
      { id: "icon", k: "avatar", p: { ...member, icon: "users" } },
      { id: "picture", k: "avatar", p: { ...member, blob: "unavailable" } },
      { id: "blank", k: "avatar", p: { ...member, text: "" } },
      { id: "square", k: "avatar", p: { ...member, variant: "square" } },
      { id: "rows", k: "list", c: [{ id: "mention", k: "item", p: { label: "@şule", mark: member } }] },
      { id: "picker", k: "picker", p: { title: "Members", items: [
        { id: "person", label: "@şule", mark: { ...member, palette: 3 } },
        { id: "endpoint", label: "şule endpoint", mark: { text: "Şule", seed: "şule" } },
      ] } },
    ] }]] });
  });
  const shadow = host.firstElementChild!.shadowRoot!;
  const node = (id: string) => shadow.querySelector<HTMLElement>(`[data-id="${id}"]`)!;
  const pixels = (id: string) => node(id).querySelector<HTMLElement>(".av-pixel")!;
  const path = pixels("face").querySelector("path")!.getAttribute("d");
  for (const id of ["fallback", "mention", "picker"]) expect(pixels(id).querySelector("path")!.getAttribute("d")).toBe(path);
  expect(pixels("face").dataset.avatarPalette).toBe("3");
  expect(pixels("picker").dataset.avatarPalette).toBe("3");
  expect(pixels("mention").dataset.avatarPalette).toBe(pixels("fallback").dataset.avatarPalette);
  expect(node("picker").querySelectorAll(".av-pixel")).toHaveLength(1);
  for (const id of ["old", "icon", "picture", "blank", "square"]) expect(pixels(id)).toBeNull();
  expect(node("face").textContent).toBe("");
  expect(node("face").title).toBe("Şule");
  expect(node("face").getAttribute("aria-label")).toBe("Şule");
  expect(node("face").querySelector('.av-dot[data-tone="success"]')).not.toBeNull();
  act(() => tsp.dispose());
});
