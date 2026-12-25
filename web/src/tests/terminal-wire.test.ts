import { expect, test } from "vitest";
import blob from "../../fixtures/kinds/image.jsonl?raw";
import day from "../../fixtures/paper-kite.jsonl?raw";
import { parseRecording } from "../link/recording";
import { type ProgramStatus, TerminalWire, terminalInput } from "../link/terminal";

const apc = (verb: string, body: string, params = "") => `\x1b_tsp;${verb};${params}${body}\x1b\\`;
const bytes = (value: string) => Buffer.from(value);

function wire() {
  const messages: unknown[] = [], errors: string[] = [], clipboard: string[] = [];
  const decoder = new TerminalWire({ message: m => messages.push(m), error: e => errors.push(e), clipboard: s => clipboard.push(s) });
  return { messages, errors, clipboard, feed: (bytes: Uint8Array) => decoder.feed(bytes) };
}

test("recorded SDK messages and blob metadata survive terminal and WebSocket framing", () => {
  const { feed, messages, errors } = wire();
  const expected = [...parseRecording(day), ...parseRecording(blob)].filter(row => row.dir === "out")
    .map(({ t: _, ...message }) => message);
  const stream = bytes(expected.map(m => apc(m.verb, m.verb === "b" ? String(m.body) : JSON.stringify(m.body),
    m.verb === "b" ? Object.entries(m.params ?? {}).map(([k, v]) => `${k}=${v};`).join("") : "")).join(""));
  for (let i = 0; i < stream.length; i += 7) feed(stream.subarray(i, i + 7));
  expect(messages).toEqual(expected);
  expect(errors).toEqual([]);
});

test("a numbered input goes in one packet, between the events that hold the program's frames", () => {
  const sent = (message: Parameters<typeof terminalInput>[0]) => Buffer.from(terminalInput(message)).toString();
  const around = (input: string) => `${apc("e", '{"ev":"typing"}')}${input}${apc("e", '{"ev":"typed","n":7}')}`;
  expect(sent({ verb: "k", body: { data: "ğ" }, typed: 7 })).toBe(around("ğ"));
  expect(sent({ verb: "e", body: { ev: "undo", id: "ed" }, typed: 7 })).toBe(around(apc("e", '{"ev":"undo","id":"ed"}')));
  expect(sent({ verb: "k", body: { data: "ğ" } })).toBe("ğ");
});

test("SDK chunks join before UTF-8 decoding, even when splits cross a code point", () => {
  const { feed, messages, clipboard, errors } = wire();
  const start = bytes('{"text":"İ');
  const stream = Buffer.concat([bytes("plain\x1b[?2004h\x1b_tsp;f;c=1;m=1;"), start.subarray(0, -1),
    bytes("\x1b\\\x1b_tsp;f;c=1;"), start.subarray(-1), bytes('stanbul; x=1"}\x1b\\'),
    bytes(apc("b", "YWJj", "c=2;mime=image/png;m=1;")), bytes(apc("b", "ZGU=", "c=2;")),
    bytes("\x1b]52;c;?\x1b\\"), bytes(`\x1b]52;c;${bytes("İzmir").toString("base64")}\x1b\\`)]);
  for (const byte of stream) feed(Uint8Array.of(byte));
  expect(messages).toEqual([
    { dir: "out", verb: "f", body: { text: "İstanbul; x=1" } },
    { dir: "out", verb: "b", body: "YWJjZGU=", params: { mime: "image/png" } },
  ]);
  expect(clipboard).toEqual(["İzmir"]);
  expect(errors).toEqual([]);
});

test("a bad or interrupted packet does not eat the next frame", () => {
  const { feed, errors, messages } = wire();
  feed(bytes(apc("f", "{", "c=1;m=1;") + apc("f", "?") + apc("x", '{"id":"s1"}')));
  expect(errors).toEqual(["Interrupted chunked terminal packet.", "Malformed terminal packet."]);
  expect(messages).toEqual([{ dir: "out", verb: "x", body: { id: "s1" } }]);
});

test("a program's OSC 7501 status is read as Tern reads it and a bad one is dropped silently", () => {
  const statuses: ProgramStatus[] = [], errors: string[] = [], messages: unknown[] = [];
  const decoder = new TerminalWire({ message: m => messages.push(m), error: e => errors.push(e), clipboard: () => {}, status: s => statuses.push(s) });
  const b64 = (text: string) => bytes(text).toString("base64");
  const stream = bytes([
    `\x1b]7501;state=blocked:kind=permission:app=collab:title=${b64("Göl")}:msg=${b64("@alice asks: Bash ls")}:future=1\x1b\\`,
    `\x1b]7501;state=blocked:kind=question:app=collab:msg=${b64("@bob: hi")}:quiet=1\x07`,
    "\x1b]7501;state=idle:app=collab:msg=@@@\x1b\\",
    `\x1b]7501;state=error:msg=${b64("x".repeat(2100))}\x1b\\`,
    "\x1b]7501;app=collab\x1b\\",
    "\x1b]7501;state=done:app=collab\x1b\\",
    "\x1b]7501;state=idle:working=1:waiting=0\x1b\\",
    "\x1b]7501;state=blocked:working=0:waiting=99\x1b\\",
    "\x1b]7501;state=working:working=true:waiting=100\x1b\\",
    "\x1b]7501;state=blocked:event=1798300000123:working=0:waiting=1\x1b\\",
    "\x1b]7501;state=blocked:event=-1\x1b\\",
    apc("x", '{"id":"s1"}'),
  ].join(""));
  for (let i = 0; i < stream.length; i += 5) decoder.feed(stream.subarray(i, i + 5));
  expect(statuses).toEqual([
    { state: "blocked", kind: "permission", title: "Göl", msg: "@alice asks: Bash ls", quiet: false },
    { state: "blocked", kind: "question", title: undefined, msg: "@bob: hi", quiet: true },
    { state: "done", kind: undefined, title: undefined, msg: undefined, quiet: false },
    { state: "idle", kind: undefined, title: undefined, msg: undefined, quiet: false, working: true, waiting: 0 },
    { state: "blocked", kind: undefined, title: undefined, msg: undefined, quiet: false, working: false, waiting: 99 },
    { state: "working", kind: undefined, title: undefined, msg: undefined, quiet: false },
    { state: "blocked", kind: undefined, title: undefined, msg: undefined, quiet: false, working: false, waiting: 1, event: 1798300000123 },
    { state: "blocked", kind: undefined, title: undefined, msg: undefined, quiet: false },
  ]);
  expect(errors).toEqual([]);
  expect(messages).toEqual([{ dir: "out", verb: "x", body: { id: "s1" } }]);
});

test("replies and events get APC framing, but keystrokes keep the original UTF-8 bytes", () => {
  expect(terminalInput({ verb: "r", body: { r: "hello", v: 1 } })).toEqual(new Uint8Array(bytes(apc("r", '{"r":"hello","v":1}'))));
  expect(terminalInput({ verb: "e", body: { ev: "ack", sf: "s1", s: 2 } })).toEqual(new Uint8Array(bytes(apc("e", '{"ev":"ack","sf":"s1","s":2}'))));
  const text = "\x1b[200~İzmir\x1b[201~";
  expect(terminalInput({ verb: "k", body: { data: text } })).toEqual(new Uint8Array(bytes(text)));
});
