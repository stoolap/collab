import { createHmac } from "node:crypto";
import { afterEach, expect, test, vi } from "vitest";
import vector from "../../fixtures/live-proof.json";
import { LiveLink } from "../link/live";
import { answerProof, protocol } from "../link/proof";

const url = new URL(`ws://${vector.host}/live`);
const hash = (c: string, label: string, page = vector.page) => createHmac("sha256", Buffer.from(vector.key, "hex"))
  .update(`${protocol} ${label}\0`).update(Buffer.from(c + vector.s, "hex")).update(vector.host).update(Buffer.from(page, "hex")).digest("hex");

class Socket extends EventTarget {
  static OPEN = 1;
  static CLOSING = 2;
  readyState = Socket.OPEN;
  protocol = protocol;
  binaryType = "";
  sent: unknown[] = [];
  send(data: string | Uint8Array) { this.sent.push(typeof data === "string" ? JSON.parse(data) : data); }
  close() { this.readyState = Socket.CLOSING; }
  receive(value: object | ArrayBuffer) {
    this.dispatchEvent(Object.assign(new Event("message"), { data: value instanceof ArrayBuffer ? value : JSON.stringify(value) }));
  }
  disconnect(code: number) {
    this.readyState = 3;
    this.dispatchEvent(Object.assign(new Event("close"), { code }));
  }
}

const links: LiveLink[] = [];
afterEach(() => {
  for (const link of links.splice(0)) link.dispose();
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

function fixture(key: string | null) {
  const sockets: Socket[] = [];
  vi.stubGlobal("WebSocket", class extends Socket { constructor() { super(); sockets.push(this); } });
  const events = { status: vi.fn(), open: vi.fn(), bytes: vi.fn(), closed: vi.fn(), key: vi.fn(), reload: vi.fn() };
  const client = new LiveLink(url, key, events);
  links.push(client);
  client.connect();
  return { sockets, client, events };
}

test("browser and server share the full host-bound proof including the page hash", async () => {
  const { key, c, s, host, page, server, tab } = vector;
  expect(await answerProof(key, c, s, host, page, server)).toBe(tab);
  expect(await answerProof(key, c, s, host, "a".repeat(64), server)).toBeUndefined();
  expect(await answerProof(key, c, s, "localhost:5555", page, server)).toBeUndefined();
});

test("a code goes once, and the connection sends terminal bytes only after open", () => {
  const { client, sockets: [socket], events } = fixture(null);
  const bytes = Uint8Array.of(27, 95);
  client.send(bytes);
  socket.receive({ t: "hello", page: vector.page });
  expect(events.status).toHaveBeenLastCalledWith("Enter the six-digit code shown in Tern or in the terminal that runs collab web serve.", true);
  client.pair("12 3456");
  expect(socket.sent).toEqual([]);
  client.pair("123 456");
  client.pair("123456");
  expect(socket.sent).toEqual([{ t: "code", code: "123456" }]);
  socket.receive({ t: "no", why: "wrong", left: 1 });
  expect(events.status).toHaveBeenLastCalledWith("Incorrect code. 1 try left.", true);
  client.pair("654321");
  socket.receive({ t: "open", key: vector.key });
  expect(events.key).toHaveBeenCalledExactlyOnceWith(vector.key);
  expect(events.open).toHaveBeenCalledTimes(1);
  client.send(bytes);
  expect(socket.sent.at(-1)).toBe(bytes);
  socket.receive(bytes.buffer);
  expect(events.bytes).toHaveBeenCalledExactlyOnceWith(bytes);
});

test("an unavailable code reports no usable tries and asks for a new code", () => {
  const { client, sockets: [socket], events } = fixture(null);
  socket.receive({ t: "hello", page: vector.page });
  client.pair("123456");
  socket.receive({ t: "no", why: "expired" });
  expect(events.status).toHaveBeenLastCalledWith(expect.stringContaining("No tries left for that code."), true);
  client.pair("654321");
  expect(socket.sent).toEqual([{ t: "code", code: "123456" }, { t: "code", code: "654321" }]);
});

test("local image previews require a negotiated grant independent of uploads", () => {
  const { client, sockets: [socket], events } = fixture(null);
  socket.receive({ t: "hello", page: vector.page, attachments: true, image_preview: true });
  client.pair("123456");
  expect(socket.sent).toEqual([{ t: "code", code: "123456", image_preview: true }]);
  const preview = { token: "a".repeat(64), max_bytes: 2 << 20 };
  socket.receive({ t: "open", key: vector.key, image_preview: preview });
  expect(events.open).toHaveBeenCalledExactlyOnceWith(undefined, preview, undefined);
});

test("project file access is requested only from a server that offers it", () => {
  const { client, sockets: [socket], events } = fixture(null);
  socket.receive({ t: "hello", page: vector.page, files: true });
  client.pair("123456");
  expect(socket.sent).toEqual([{ t: "code", code: "123456", files: true }]);
  const files = { token: "b".repeat(64), max_bytes: 1 << 20 };
  socket.receive({ t: "open", key: vector.key, files });
  expect(events.open).toHaveBeenCalledExactlyOnceWith(undefined, undefined, files);
});

test("a dropped code is not replayed, and takeover stops both retries and sends", () => {
  vi.useFakeTimers();
  const { client, sockets, events } = fixture(null);
  sockets[0].receive({ t: "hello", page: vector.page });
  client.pair("123456");
  sockets[0].disconnect(1006);
  expect(events.status).toHaveBeenLastCalledWith("Connection lost. Reconnecting…");
  vi.advanceTimersByTime(250);
  sockets[1].receive({ t: "hello", page: vector.page });
  expect(sockets[1].sent).toEqual([]);
  client.pair("654321");
  sockets[1].receive({ t: "open", key: vector.key });
  sockets[1].disconnect(4000);
  client.send(Uint8Array.of(1));
  client.connect();
  vi.advanceTimersByTime(4000);
  expect(sockets).toHaveLength(2);
  expect(sockets[1].sent).toEqual([{ t: "code", code: "654321" }]);
  expect(events.status).toHaveBeenLastCalledWith("This group is open in another tab. Reload this page to use it here.");
  expect(events.key).toHaveBeenCalledExactlyOnceWith(vector.key);
});

test("reloading a replaced tab starts a fresh proof with its stored key", async () => {
  const { sockets: [reloaded], events } = fixture(vector.key);
  reloaded.receive({ t: "hello", page: vector.page });
  const [{ c }] = reloaded.sent as { c: string }[];
  reloaded.receive({ t: "proof", s: vector.s, mac: hash(c, "server") });
  await vi.waitFor(() => expect(reloaded.sent.at(-1)).toEqual({ t: "answer", mac: hash(c, "tab") }));
  reloaded.receive({ t: "open" });
  expect(events.open).toHaveBeenCalledTimes(1);
  expect(events.status).not.toHaveBeenCalledWith(expect.any(String), true);
});

test("proof and terminal timeouts keep the stored key and back off until terminal bytes arrive", async () => {
  vi.useFakeTimers();
  const { sockets, events } = fixture(vector.key);
  const prove = async (socket: Socket) => {
    socket.receive({ t: "hello", page: vector.page });
    const [{ c }] = socket.sent as { c: string }[];
    expect(c).toMatch(/^[0-9a-f]{64}$/);
    socket.receive({ t: "proof", s: vector.s, mac: hash(c, "server") });
    await vi.waitFor(() => expect(socket.sent.at(-1)).toEqual({ t: "answer", mac: hash(c, "tab") }));
  };
  sockets[0].receive({ t: "hello", page: vector.page });
  sockets[0].disconnect(1006);
  vi.advanceTimersByTime(250);
  await prove(sockets[1]);
  sockets[1].receive({ t: "open" });
  sockets[1].disconnect(1000);
  vi.advanceTimersByTime(499);
  expect(sockets).toHaveLength(2);
  vi.advanceTimersByTime(1);
  await prove(sockets[2]);
  sockets[2].receive({ t: "open" });
  sockets[2].receive(Uint8Array.of(27, 95).buffer);
  sockets[2].disconnect(1006);
  vi.advanceTimersByTime(250);
  expect(sockets).toHaveLength(4);
  expect(events.key).not.toHaveBeenCalled();
  expect(events.status).not.toHaveBeenCalledWith(expect.any(String), true);
});

test("a different page needs a fresh valid server proof and an open before it can reload", async () => {
  const { sockets, events } = fixture(vector.key);
  const authenticate = async (socket: Socket, page: string) => {
    socket.receive({ t: "hello", page });
    const [{ c }] = socket.sent as { c: string }[];
    socket.receive({ t: "proof", s: vector.s, mac: hash(c, "server", page) });
    await vi.waitFor(() => expect(socket.sent.at(-1)).toEqual({ t: "answer", mac: hash(c, "tab", page) }));
    expect(events.reload).not.toHaveBeenCalled();
    socket.receive({ t: "open" });
  };
  await authenticate(sockets[0], vector.page);
  sockets[0].disconnect(4002);
  await vi.waitFor(() => expect(sockets).toHaveLength(2));
  sockets[1].receive({ t: "hello", page: "5".repeat(64) });
  sockets[1].disconnect(4006);
  expect(events.reload).not.toHaveBeenCalled();
  await vi.waitFor(() => expect(sockets).toHaveLength(3));
  await authenticate(sockets[2], "5".repeat(64));
  expect(events.reload).toHaveBeenCalledTimes(1);
});

test("a fake server cannot get a proof from the tab by replaying a previous server MAC", async () => {
  const { sockets: [socket], events } = fixture(vector.key);
  socket.receive({ t: "hello", page: vector.page });
  socket.receive({ t: "proof", s: vector.s, mac: vector.server });
  await vi.waitFor(() => expect(events.status).toHaveBeenLastCalledWith(expect.stringContaining("Your group is not at this address.")));
  expect(events.status).toHaveBeenLastCalledWith(expect.stringContaining("press Enter in the terminal that runs collab web serve"));
  expect(socket.sent).toEqual([{ t: "resume", c: expect.stringMatching(/^[0-9a-f]{64}$/) }]);
  expect(events.key).toHaveBeenCalledExactlyOnceWith();
  expect(events.open).not.toHaveBeenCalled();
  expect(events.reload).not.toHaveBeenCalled();
});
