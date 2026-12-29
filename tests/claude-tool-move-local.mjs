// Local contract probe. Run: node tests/claude-tool-move-local.mjs /path/to/collab /path/to/claude
// Both programs run with a temporary home and fake credentials. The model endpoint is loopback.
// Set TERN=/path/to/tern to resume in Tern and require a retained local command.
import assert from "node:assert/strict";
import { spawn, execFileSync } from "node:child_process";
import { once } from "node:events";
import { mkdtempSync, mkdirSync, readFileSync, readdirSync, realpathSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { createServer } from "node:http";
import { dirname, join, resolve } from "node:path";
import { setTimeout as delay } from "node:timers/promises";

assert.equal(process.argv.length, 4, "Pass paths to the Collab and Claude Code binaries.");
const collab = realpathSync(process.argv[2]), claude = resolve(process.argv[3]);
const tern = process.env.TERN;
const dir = mkdtempSync("/tmp/cb-move-");
const repo = join(dir, "repo"), home = join(dir, "home"), config = join(home, ".claude");
const summary = "Fixture summary: the report needs a totals check.";
const oldThinking = "Fixture old thinking, not part of the handoff.";
const requests = [];
const tools = r => (r.tools ?? []).filter(t => t.name?.startsWith("mcp__collab__")).sort((a, b) => a.name.localeCompare(b.name));
const usage = { input_tokens: 100, output_tokens: 1, cache_creation_input_tokens: 0, cache_read_input_tokens: 0 };
const endpoint = createServer(async (req, res) => {
  let text = "";
  for await (const chunk of req) text += chunk;
  if (!req.url.startsWith("/v1/messages") || !text) {
    res.writeHead(404).end();
    return;
  }
  const body = JSON.parse(text);
  if (req.url.startsWith("/v1/messages/count_tokens")) {
    res.writeHead(200, { "Content-Type": "application/json" }).end('{"input_tokens":100}');
    return;
  }
  requests.push(body);
  const content = [{ type: "text", text: requests.length <= 2 ? "Fixture turn complete." : summary }];
  if (requests.length === 1) content.unshift({ type: "thinking", thinking: oldThinking, signature: "Zml4dHVyZQ==" });
  const message = { id: `msg_fixture_${requests.length}`, type: "message", role: "assistant", model: body.model, content, stop_reason: "end_turn", stop_sequence: null, usage };
  if (!body.stream) {
    res.writeHead(200, { "Content-Type": "application/json" }).end(JSON.stringify(message));
    return;
  }
  res.writeHead(200, { "Content-Type": "text/event-stream" });
  const event = (type, fields = {}) => res.write(`event: ${type}\ndata: ${JSON.stringify({ type, ...fields })}\n\n`);
  event("message_start", { message: { ...message, content: [], stop_reason: null } });
  for (const [index, block] of content.entries()) {
    const thinking = block.type === "thinking";
    const content_block = thinking ? { type: "thinking", thinking: "", signature: "" } : { type: "text", text: "" };
    event("content_block_start", { index, content_block });
    if (thinking) {
      event("content_block_delta", { index, delta: { type: "thinking_delta", thinking: block.thinking } });
      event("content_block_delta", { index, delta: { type: "signature_delta", signature: block.signature } });
    } else {
      event("content_block_delta", { index, delta: { type: "text_delta", text: block.text } });
    }
    event("content_block_stop", { index });
  }
  event("message_delta", { delta: { stop_reason: "end_turn", stop_sequence: null }, usage: { output_tokens: 1 } });
  event("message_stop");
  res.end();
});

let group, out = "";
try {
  for (const path of [repo, home, config]) mkdirSync(path, { mode: 0o700 });
  mkdirSync(join(dir, "bin"));
  symlinkSync(claude, join(dir, "bin", "claude"));
  endpoint.listen(0, "127.0.0.1");
  await once(endpoint, "listening");
  const env = {
    PATH: `${join(dir, "bin")}:${dirname(collab)}:/usr/bin:/bin`, HOME: home, USER: "fixture", SHELL: "/bin/sh", LANG: "C.UTF-8", TERM: "xterm-256color",
    COLLAB_HOME: join(dir, "collab"), COLLAB_NO_UPDATE: "1", COLLAB_TSP: "0", GIT_CONFIG_NOSYSTEM: "1", CLAUDE_CONFIG_DIR: config,
    ANTHROPIC_BASE_URL: `http://127.0.0.1:${endpoint.address().port}`, ANTHROPIC_API_KEY: "sk-ant-api03-local-fixture",
    ANTHROPIC_MODEL: "claude-sonnet-4-6", CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC: "1", DISABLE_NON_ESSENTIAL_MODEL_CALLS: "1",
    HTTP_PROXY: "http://127.0.0.1:1", HTTPS_PROXY: "http://127.0.0.1:1", ALL_PROXY: "http://127.0.0.1:1", NO_PROXY: "127.0.0.1,localhost",
    FIXTURE_COLLAB: collab,
  };
  const run = (exe, ...args) => execFileSync(exe, args, { cwd: repo, env, encoding: "utf8", timeout: 10_000 });
  const say = text => run(collab, "say", `@ann ${text}`);
  const status = () => {
    try { return run(collab, "status"); } catch { return ""; }
  };
  const until = async (what, check) => {
    const deadline = Date.now() + 25_000;
    while (Date.now() < deadline) {
      const result = check();
      if (result) return result;
      if (group?.exitCode !== null) break;
      await delay(100);
    }
    throw new Error(`Did not see ${what}. ${requests.length} model requests.\n${out.slice(-2000)}`);
  };
  const start = async (inTern = false) => {
    out = "";
    if (inTern) {
      const scene = join(dir, "move.txt");
      const quote = value => `'${value.replaceAll("'", "'\\''")}'`;
      const vars = Object.entries(env).filter(([key]) => key !== "COLLAB_TSP").map(([key, value]) => `${key}=${quote(value)}`);
      const command = `cd ${quote(repo)} && exec env -i ${vars.join(" ")} ${quote(collab)} up --members ann`;
      writeFileSync(scene, ["ready", `run ${JSON.stringify(command)}`, "move 100 100", "split down", 'run "sleep 10" done', "shot tool-move", ""].join("\n"));
      group = spawn(tern, ["shot", scene, "--out", dir, "--size", "1300x850", "--scale", "1", "--theme", "dark"], {
        cwd: repo, env: { ...env, TERN_CONFIG_DIR: join(dir, "tern"), TERN_DAEMON_SOCKET: join(dir, "tern.sock"), XDG_STATE_HOME: join(dir, "state"), XDG_CACHE_HOME: join(dir, "cache") },
        stdio: ["pipe", "pipe", "pipe"],
      });
    } else {
      group = spawn("script", ["-qefc", 'stty rows 30 cols 100; exec "$FIXTURE_COLLAB" up --members ann', "/dev/null"], {
        cwd: repo, env, stdio: ["pipe", "pipe", "pipe"],
      });
    }
    for (const stream of [group.stdout, group.stderr]) stream.on("data", bytes => { out += bytes; });
    await until("the running group", () => status().startsWith("collab runs for "));
  };
  run("git", "init", "-qb", "main");
  run("git", "config", "--global", "user.name", "Fixture");
  run("git", "config", "--global", "user.email", "fixture@example.invalid");
  run("git", "commit", "--allow-empty", "-qm", "Fixture");
  // Collab finds its member list by project path and its FNV-1a hash.
  let hash = 0xcbf29ce484222325n;
  for (const byte of Buffer.from(repo)) hash = BigInt.asUintN(64, (hash ^ BigInt(byte)) * 0x100000001b3n);
  const data = join(env.COLLAB_HOME, "repo", (hash >> 32n).toString(16).padStart(8, "0"));
  mkdirSync(data, { recursive: true, mode: 0o700 });
  writeFileSync(join(data, "members"), "ann");
  await start();
  say("Start the report.");
  await until("the end of the first turn", () => requests.length > 0 && status().includes("ann (idle)"));
  const projects = join(config, "projects");
  const oldPath = await until("Claude Code's original thinking in its transcript", () => {
    for (const folder of readdirSync(projects)) {
      const path = join(projects, folder);
      for (const name of readdirSync(path).filter(name => name.endsWith(".jsonl"))) {
        const transcript = join(path, name);
        if (readFileSync(transcript, "utf8").includes(oldThinking)) return transcript;
      }
    }
  });
  const stopped = once(group, "exit");
  group.stdin.write("/quit\r");
  await stopped;
  // Seed the older kept tool list in this disposable fixture only.
  const prompt = join(data, "prompt", "ann");
  const originalPrompt = readFileSync(prompt, "utf8");
  assert.match(originalPrompt, /\ncollab tool set: [^\n]+$/);
  writeFileSync(prompt, originalPrompt.replace(/\ncollab tool set: [^\n]+$/, "\ncollab tool set: ask"));

  await start(Boolean(tern));
  say("Finish the report.");
  await until("the completed compaction", () => readFileSync(oldPath, "utf8").includes('"isCompactSummary":true') && status().includes("ann (idle)"));
  const probe = readFileSync(oldPath, "utf8").trimEnd().split("\n").map(JSON.parse);
  const boundary = probe.find(r => r.subtype === "compact_boundary");
  const kept = boundary.compactMetadata.preservedMessages.uuids;
  const commands = kept.filter(id => {
    const row = probe.find(r => r.uuid === id);
    return row.type === "system" && row.subtype === "local_command";
  });
  if (tern) assert.ok(commands.length, "Tern kept a system/local_command record in this fixture.");
  const retained = kept.filter(id => !commands.includes(id)).flatMap(id => {
    const row = probe.find(r => r.uuid === id);
    if (row.isMeta || row.isCompactSummary) return [];
    const content = row.message.content;
    const author = row.type === "assistant" ? "Assistant" : "User";
    return typeof content === "string" ? [`${author}: ${content}`] : content.flatMap(c => c.type === "text" ? [`${author}: ${c.text}`] : []);
  });
  assert.ok(retained.length || commands.length, "Claude Code kept a non-empty tail in this fixture.");
  const beforeWake = requests.length;
  say("Handoff wake: check the totals.");
  const first = await until("the first main request after the wake", () => requests.slice(beforeWake).find(r => tools(r).length));
  assert.ok(tools(requests[0]).some(t => t.name === "mcp__collab__compare_shots"), "The baseline includes the current tools.");
  assert.deepEqual(tools(first), tools(requests[0]));
  const user = first.messages.find(m => m.role === "user");
  const text = typeof user.content === "string" ? user.content : user.content.filter(b => b.type === "text").map(b => b.text).join("\n");
  assert.ok(text.includes("[collab] You are in a new conversation with the current tools."));
  const record = retained.length ? `${summary}\n\nMessages after the summary, kept whole:\n${retained.join("\n")}` : summary;
  const expected = `Previous transcript: ${oldPath}\n\n${record}\n\n`;
  assert.ok(text.includes(expected), "The handoff includes the transcript path, summary and only the allowed tail text.");
  assert.equal(text.match(/Handoff wake: check the totals\./g)?.length, 1);
  assert.ok(!JSON.stringify(first.messages).includes(oldThinking));
  assert.ok(!first.messages.some(m => Array.isArray(m.content) && m.content.some(c => c.type === "thinking" || c.type === "redacted_thinking")));
  console.log(`${run(claude, "--version").trim()}: ${tools(first).length} current MCP tools. The first new request carries the summary, old transcript path, ${retained.length} retained text item(s) and one wake. It omits old thinking and ${commands.length} system/local_command record(s).`);
} finally {
  if (group?.exitCode === null && group.signalCode === null) {
    const stopped = once(group, "exit");
    group.kill("SIGTERM");
    await stopped;
  }
  endpoint.closeAllConnections();
  endpoint.close();
  rmSync(dir, { recursive: true, force: true });
}
