import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { createRequire } from "node:module";
import { test } from "node:test";

// desktop/check.sh runs this in the leased Web dependency directory.
const { JSDOM } = createRequire(`${process.cwd()}/package.json`)("jsdom");
const read = name => readFileSync(new URL(`../pages/${name}`, import.meta.url), "utf8");
const settled = () => new Promise(resolve => setImmediate(resolve));

/** The page with one saved SSH group. `calls` has each command that waits for `answer`. */
async function page(projects = [], addresses = []) {
  const { window } = new JSDOM(read("projects.html"), { runScripts: "outside-only", url: "http://localhost/" });
  const calls = [], channels = [];
  window.__TAURI_INTERNALS__ = {
    transformCallback: channel => channels.push(channel),
    invoke: (command, args) => new Promise((resolve, reject) => { calls.push({ command, args, resolve, reject }); }),
  };
  window.eval(read("projects.js"));
  const list = { projects, addresses, ssh: { places: [{ host: "trial", folder: "/work" }] }, version: "1" };
  async function answer(command, value = null) {
    const call = calls.shift();
    assert.equal(call?.command, command);
    call.resolve(command === "recent_list" ? list : value);
    await settled();
  }
  await answer("recent_watch");
  await answer("recent_list");
  return {
    window, calls, answer, list,
    step: message => channels.at(-1)({ message }),
    remove: () => window.document.querySelector("#host-rows .remove-project").click(),
  };
}

/** The page of an app with the updater and the foot row. `show` gives it a new state, as the app does. */
async function updatePage(help = true) {
  const { window, calls, answer, list } = await page();
  const { document } = window;
  const card = document.getElementById("desktop-update");
  const dialog = document.getElementById("update-dialog");
  // jsdom has no modal dialogs. The focus and the late `close` event are as in a browser.
  let before;
  dialog.showModal = () => {
    before = document.activeElement;
    dialog.open = true;
    document.getElementById("update-close").focus();
  };
  dialog.close = () => {
    if (!dialog.open) return;
    dialog.open = false;
    before.focus();
    setImmediate(() => dialog.dispatchEvent(new window.Event("close")));
  };
  list.show_help = help;
  function set(status, version = null, asked = null) {
    const check = ["idle", "current", "cancelled", "failed"].includes(status);
    const actions = check ? ["check"] : status === "relaunch_failed" ? ["relaunch"]
      : ["ready", "waiting_for_projects", "waiting_for_terminal"].includes(status) ? ["install", "cancel"] : [];
    list.update = { status, version, actions, asked };
  }
  async function show(...state) {
    set(...state);
    window.dispatchEvent(new window.Event("focus"));
    await answer("recent_list");
  }
  return {
    document, calls, answer, set, show, card, dialog,
    shown: () => [...dialog.querySelectorAll("h2, p, #update-notice > *, button")].filter(part => !part.hidden).map(part => part.textContent),
    next: document.getElementById("update-next"),
    foot: document.getElementById("check-updates"),
    open: document.querySelector(".open-folder"),
    detail: () => document.getElementById("update-detail").textContent,
    current: () => document.getElementById("update-current").textContent,
    buttons: () => [...card.querySelectorAll("[data-update]:not([hidden])")].map(button => button.textContent),
  };
}
const CHECK = "Check for Updates…", CANCEL = "Cancel update", INSTALL = "Restart to update";

// The app keeps `idle` during and after its own check, also when that check fails.
for (const [status, beside] of [["idle", ""], ["current", "Up to date"]]) {
  test(`the update state ${status} shows no card`, async () => {
    const { show, card, foot, current } = await updatePage();
    await show(status);
    assert.equal(card.hidden, true);
    assert.equal(current(), beside);
    assert.equal(foot.hidden, false);
  });
}

for (const [status, version, text, buttons] of [
  ["ready", "1.2.3", "Collab 1.2.3 is ready to install.", [INSTALL, CANCEL]],
  ["waiting_for_projects", "1.2.3", "Stop running projects before installing Collab 1.2.3, then try again.", [INSTALL, CANCEL]],
  ["waiting_for_terminal", "1.2.3", "Close terminal sessions using the packaged Collab CLI before installing Collab 1.2.3, then try again.", [INSTALL, CANCEL]],
  ["installing", "1.2.3", "Installing Collab 1.2.3…", []],
  ["relaunching", "1.2.3", "Reopening Collab 1.2.3…", []],
  ["relaunch_failed", "1.2.3", "Collab 1.2.3 was installed but could not reopen.", ["Reopen Collab"]],
  ["failed", "1.2.3", "Could not install Collab 1.2.3. Check for an update to try again.", [CHECK]],
  ["cancelled", "1.2.3", "Update cancelled. Nothing was installed.", [CHECK]],
]) {
  test(`the update state ${status} shows its card`, async () => {
    const page = await updatePage();
    await page.show(status, version);
    assert.equal(page.card.hidden, false);
    assert.equal(page.detail(), text);
    assert.deepEqual(page.buttons(), buttons);
    assert.equal(page.current(), "");
    assert.equal(page.foot.hidden, !buttons.includes(CHECK));
  });
}

test("the foot row has the version and only the actions that the app allows", async () => {
  const { show, card, document } = await updatePage();
  const actions = document => [...document.querySelectorAll(".projects-foot button:not([hidden])")].map(button => button.textContent);
  const about = document => document.querySelector(".projects-foot p").textContent;
  await show("disabled");
  assert.deepEqual([actions(document), card.hidden], [["Help", "What's New"], true]);
  await show("idle");
  assert.deepEqual(actions(document), [CHECK, "Help", "What's New"]);
  assert.equal(about(document), "Collab v1");
  // The macOS app has these actions in its menu.
  const mac = await updatePage(false);
  for (const asked of [null, 1]) {
    await mac.show("current", null, asked);
    assert.deepEqual(actions(mac.document), []);
    assert.equal(about(mac.document), "Collab v1Up to date");
  }
});

test("a row has a state only when it says something, and a remote row has its folder first", async () => {
  const { window, answer, list } = await page(trialProjects(12), ["http://127.0.0.1:48123"]);
  const texts = selector => [...window.document.querySelectorAll(selector)].map(part => part.textContent);
  list.projects[0] = { ...list.projects[0], state: "attention", status: "2 waiting" };
  list.ssh.places = [{ host: "trial", folder: "/groups/Star", waiting: 1 }, { host: "trial", folder: "/" }];
  list.address_waiting = { "http://127.0.0.1:48123": 3 };
  window.dispatchEvent(new window.Event("focus"));
  await answer("recent_list");
  assert.deepEqual(texts("#project-rows .project-status"), ["2 waiting for you", "running"]);
  assert.deepEqual(texts("#host-rows .project-name"), ["Star", "/"]);
  assert.deepEqual(texts("#host-rows .project-path"), ["trial:/groups/Star", "trial:/"]);
  assert.deepEqual(texts("#host-rows .project-status"), ["1 waiting for you"]);
  assert.deepEqual(texts("#address-rows .project-identity > span"), ["127.0.0.1:48123", "http://127.0.0.1:48123"]);
  assert.deepEqual(texts("#address-rows .project-status"), ["3 waiting for you"]);
  const names = [...window.document.querySelectorAll(".remote-lists .remove-project")].map(button => button.getAttribute("aria-label"));
  assert.deepEqual(names, ["Remove /groups/Star on trial from the list", "Remove / on trial from the list", "Remove http://127.0.0.1:48123 from the list"]);
});

const results = [
  ["current", null, ["Collab is up to date", "Version 1", "Close"], "current"],
  ["failed", null, ["Check for updates", "Could not check for updates", "Check your internet connection, then try again.", "Try again", "Close"], "idle"],
  ["ready", "1.2.3", ["Collab 1.2.3 is ready to install", INSTALL, "Later"], "ready"],
];
for (const [status, version, texts, closed] of results) {
  test(`the dialog shows a person's check that ends as ${status}`, async () => {
    const { document, calls, answer, set, show, card, dialog, shown, foot, buttons, current } = await updatePage();
    await show("idle");
    foot.focus();
    foot.click();
    set("checking", null, 1);
    await answer("desktop_update");
    await answer("recent_list");
    assert.deepEqual([dialog.open, card.hidden], [true, true]);
    assert.deepEqual(shown(), ["Checking for updates…", "Cancel"]);

    await show(status, version, 1);
    assert.deepEqual([dialog.open, card.hidden], [true, true]);
    assert.deepEqual(shown(), texts);
    assert.equal(document.activeElement.id, "update-close");

    // A list from before the close does not open the dialog again.
    dialog.close();
    await show(status, version, 1);
    assert.equal(dialog.open, false);
    await answer("desktop_update");
    await show(closed, version);
    assert.equal(card.hidden, status !== "ready");
    if (status === "ready") assert.deepEqual(buttons(), [INSTALL, CANCEL]);
    assert.equal(current(), status === "current" ? "Up to date" : "");
    assert.equal(document.activeElement.dataset.update, status === "ready" ? "install" : "check");
    assert.deepEqual(calls, []);
  });

  test(`the dialog opens for a check that ended as ${status} before the page drew it`, async () => {
    const { show, dialog, shown } = await updatePage();
    await show(status, version, 1);
    assert.equal(dialog.open, true);
    assert.deepEqual(shown(), texts);
  });

  test(`the app's own check that ends as ${status} opens no dialog`, async () => {
    const { show, dialog } = await updatePage();
    await show(status === "failed" ? "idle" : status, version);
    assert.equal(dialog.open, false);
  });
}

test("the dialog tries a failed check again and gives an install to the card", async () => {
  const { calls, answer, set, show, card, dialog, shown, next, detail } = await updatePage();
  await show("failed", null, 1);
  next.focus();
  next.click();
  set("checking", null, 2);
  await answer("desktop_update");
  await answer("recent_list");
  assert.deepEqual(shown(), ["Checking for updates…", "Cancel"]);
  assert.equal(dialog.contains(dialog.ownerDocument.activeElement), true);
  await show("ready", "1.2.3", 2);
  next.click();
  set("waiting_for_projects", "1.2.3");
  await answer("desktop_update");
  await answer("recent_list");
  await settled();
  assert.deepEqual([dialog.open, card.hidden], [false, false]);
  assert.match(detail(), /^Stop running projects/);
  // The app closed the dialog, so the page sends nothing.
  assert.deepEqual(calls, []);
});

test("an error says what happened, then what to do, then the words of ssh or the system", async () => {
  const { window } = await page();
  const box = window.document.getElementById("ssh-notice");
  function notice(...error) {
    window.showNotice(box, ...error);
    return Array.from(box.children, part => `${part.localName}: ${part.textContent}`);
  }
  for (const [error, parts] of [
    [["No host named a.b was found. Check the name."], ["b: No host named a.b was found", "span: Check the name."]],
    [["The connection to trial ended."], ["b: The connection to trial ended"]],
    [["`ssh` could not connect to trial: ", "Bad `port`. Stop."], ["b: ssh could not connect to trial", "span: Bad `port`. Stop."]],
    [["", "No `file`. Stop."], ["b: No `file`. Stop."]],
  ]) assert.deepEqual(notice(...error), parts);
});

/** The page of a lost tab's `Reconnect`. `next` presses `Connect` and tells which group the attempt is for. */
async function sshPage() {
  const { window, calls, answer, list, step } = await page();
  const { document } = window;
  const dialog = document.getElementById("ssh-dialog"), host = document.getElementById("ssh-host");
  // jsdom has no modal dialogs. The `close` event is late, as in a browser.
  dialog.showModal = () => { dialog.open = true; };
  dialog.close = () => {
    if (!dialog.open) return;
    dialog.open = false;
    setImmediate(() => dialog.dispatchEvent(new window.Event("close")));
  };
  async function attempt() {
    const { host, wanted, again } = calls[0].args;
    await answer("ssh_connect");
    // The page's own objects have another prototype.
    return { host, wanted: wanted && { ...wanted }, again };
  }
  list.ssh.again = MOSS;
  window.dispatchEvent(new window.Event("focus"));
  await answer("recent_list");
  delete list.ssh.again;
  assert.deepEqual(await attempt(), { host: "trial", wanted: MOSS, again: true });
  return {
    document, dialog, calls, answer, attempt, step,
    fail: () => step({ step: "failed", text: "The connection to trial ended.", detail: "" }),
    next: () => {
      dialog.querySelector("form").dispatchEvent(new window.Event("submit", { cancelable: true }));
      return attempt();
    },
    type: text => { host.value = text; host.dispatchEvent(new window.Event("input")); },
    group: (name, more) => ({ id: name, folder: `/groups/${name}`, web: true, connected: false, why: null, ...more }),
  };
}
const MOSS = { host: "trial", folder: "/groups/moss", id: "moss" };
const NO_GROUP = { host: "trial", wanted: undefined, again: false };

test("only the next try of a failed Reconnect is for the same group", async () => {
  const again = { host: "trial", wanted: MOSS, again: true };
  const same = await sshPage();
  same.fail();
  assert.deepEqual(await same.next(), again);
  same.fail();
  assert.deepEqual(await same.next(), again);

  const typed = await sshPage();
  typed.fail();
  typed.type("tria");
  typed.type("trial");
  assert.deepEqual(await typed.next(), NO_GROUP);

  const closed = await sshPage();
  closed.fail();
  closed.document.getElementById("ssh-cancel").click();
  await settled();
  closed.document.getElementById("open-ssh").click();
  assert.deepEqual(await closed.next(), NO_GROUP);

  // Another saved row has its own group.
  const row = await sshPage();
  row.fail();
  row.document.querySelector("#host-rows button").click();
  const saved = { host: "trial", wanted: { host: "trial", folder: "/work" }, again: false };
  assert.deepEqual(await row.attempt(), saved);
  row.fail();
  assert.deepEqual(await row.next(), saved);

  // A group that the person picked from the list.
  const picked = await sshPage();
  picked.step({ step: "groups", groups: [picked.group("kite")], more: 0 });
  picked.document.querySelector("#ssh-groups button").click();
  await picked.answer("ssh_open");
  picked.fail();
  assert.deepEqual(await picked.next(), NO_GROUP);
});

test("Enter in the list opens no other group than the wanted one", async () => {
  const { document, step, group, dialog, calls } = await sshPage();
  const focus = groups => {
    step({ step: "groups", groups, more: 0 });
    assert.equal(dialog.dataset.step, "groups");
    return document.activeElement.querySelector("strong, .project-name")?.textContent ?? document.activeElement.id;
  };
  assert.equal(focus([group("kite"), group("reed")]), "ssh-cancel");
  assert.equal(focus([group("kite"), group("moss", { web: false })]), "ssh-cancel");
  assert.equal(focus([group("kite"), group("moss", { connected: true })]), "ssh-cancel");
  assert.equal(focus([group("other", { folder: "/groups/moss" })]), "ssh-cancel", "the same text is another group");
  assert.deepEqual(calls, []);
});

test("a wanted group that did not open has its reason, and Try again is for the same group", async () => {
  const { document, step, group, attempt, calls } = await sshPage();
  const box = document.getElementById("ssh-notice"), next = document.getElementById("ssh-next");
  // The name comes from another machine: it is no code and no sentence of the app.
  const name = "a. `b` <i>";
  for (const [reason, why, happened, advice] of [
    ["not_running", null, "is not running on trial", "Start it there, then try again."],
    ["no_answer", null, "did not answer on trial in time", "It is running. Wait a moment, then try again."],
    ["no_room", null, "is not in the list from trial", `Not all groups fit in the list. If ${name} runs there, stop a group that you do not need, then try again.`],
    ["unknown", null, "is not in the list from trial", "Check that it runs there, then try again."],
    ["no_web", "No `Web`. Stop.", "cannot open in a window", "Check it on trial, then try again."],
  ]) {
    step({ step: "groups", groups: [group("kite")], more: 0, missing: { name, reason, why } });
    assert.deepEqual(Array.from(box.children, part => part.textContent), [`${name} ${happened}`, advice, why].filter(Boolean));
    assert.deepEqual([box.hidden, box.querySelector("code, i"), next.hidden, next.textContent], [false, null, false, "Try again"]);
    assert.equal(document.activeElement, next);
    next.click();
    assert.deepEqual(await attempt(), { host: "trial", wanted: MOSS, again: true });
  }
  step({ step: "groups", groups: [group("kite")], more: 0, missing: null });
  assert.deepEqual([box.hidden, next.hidden, document.activeElement.id], [true, true, "ssh-cancel"]);
  assert.deepEqual(calls, []);
});

test("only the missing row's host gets its saved folder", async () => {
  const { document, dialog, step, group, calls, answer, attempt } = await sshPage();
  const folder = document.getElementById("ssh-folder");
  step({ step: "groups", groups: [group("kite")], more: 0, missing: { name: "moss", reason: "not_running", why: null } });
  document.getElementById("ssh-start-group").click();
  assert.equal(document.activeElement, folder);
  assert.equal(folder.value, MOSS.folder);
  document.getElementById("ssh-cancel").click();
  await settled();
  await answer("ssh_cancel");
  document.getElementById("open-ssh").click();
  document.getElementById("ssh-host").value = "reed";
  document.getElementById("ssh-next").click();
  assert.deepEqual(await attempt(), { host: "reed", wanted: undefined, again: false });
  step({ step: "groups", groups: [group("kite")], more: 0, missing: null });
  document.getElementById("ssh-start-group").click();
  assert.equal(folder.value, "");
  assert.equal(dialog.dataset.step, "folder");
  assert.deepEqual(calls, []);
});

test("starting another folder leaves the old Reconnect behind if SSH ends", async () => {
  const { document, step, group, calls, answer, fail, next } = await sshPage();
  step({ step: "groups", groups: [group("kite")], more: 0, missing: { name: "moss", reason: "not_running", why: null } });
  document.getElementById("ssh-start-group").click();
  const folder = document.getElementById("ssh-folder");
  folder.value = "/groups/kite";
  folder.dispatchEvent(new document.defaultView.Event("input"));
  document.getElementById("ssh-next").click();
  assert.equal(calls[0].args.folder, "/groups/kite");
  await answer("ssh_start");
  fail();
  assert.deepEqual(await next(), NO_GROUP);
  step({ step: "groups", groups: [group("moss")], more: 0, missing: null });
  assert.deepEqual(calls, []);
});

const dockerFolder = { folder: "/work/kite", name: "kite", trouble: null };
const dockerRow = (name, more) => ({ name, path: `/work/${name}`, project: name, waiting: 0, state: null, replaced: null, trouble: null, stop_failed: false, ...more });

async function dockerPage(projects = []) {
  const { window, list, answer, calls, step } = await page();
  const { document } = window;
  const el = id => document.getElementById(id);
  const dialog = el("docker-dialog"), open = el("open-docker"), next = el("docker-next"), cancel = el("docker-cancel");
  let opens = 0;
  dialog.showModal = () => { opens++; dialog.open = true; };
  dialog.close = () => {
    if (!dialog.open) return;
    dialog.open = false;
    setImmediate(() => dialog.dispatchEvent(new window.Event("close")));
  };
  const select = async () => {
    open.click();
    await answer("docker_check");
  };
  assert(open.hidden, "Windows does not offer Docker");
  const refresh = async rows => {
    list.docker = { projects: rows };
    window.dispatchEvent(new window.Event("focus"));
    await answer("recent_list");
  };
  await refresh(projects);
  assert(!open.hidden);
  return { document, window, el, dialog, open, next, cancel, answer, calls, step, select, refresh, opens: () => opens };
}

test("checking Docker waits 300 ms and a late answer after Cancel opens no picker", async () => {
  const ui = await dockerPage();
  ui.open.click();
  await new Promise(resolve => setTimeout(resolve, 330));
  assert.equal(ui.dialog.dataset.step, "checking");
  assert(ui.dialog.open);
  assert.equal(ui.document.activeElement, ui.cancel);
  ui.dialog.dispatchEvent(new ui.window.Event("cancel", { cancelable: true }));
  await ui.answer("docker_check");
  assert.equal(ui.dialog.open, false);
  assert.deepEqual(ui.calls, []);

  await ui.select();
  assert.equal(ui.opens(), 1, "a fast engine opens no dialog");
  assert(ui.open.disabled);
  ui.open.click();
  await ui.answer("docker_pick");
  assert.deepEqual(ui.calls, [], "one native picker at a time");
  assert.equal(ui.dialog.open, false);
  assert(!ui.open.disabled);
});

test("Docker engine failures name the remedy and never open a folder picker", async () => {
  const ui = await dockerPage();
  for (const [reason, text, detail] of [
    ["no_engine", "Docker was not found", ""],
    ["not_running", "Docker is not running", "Cannot connect to the Docker daemon.\nNot another line."],
    ["remote", "Docker here points to another computer", "DOCKER_HOST"],
  ]) {
    ui.open.click();
    assert.equal(ui.calls[0].command, "docker_check");
    ui.calls.shift().reject({ reason, detail });
    await settled();
    assert.equal(ui.dialog.dataset.step, "engine");
    assert.equal(ui.el("docker-notice").firstChild.textContent, text);
    assert.equal(ui.el("docker-notice").querySelector(".notice-detail")?.textContent, detail.split("\n")[0] || undefined);
    assert.equal(ui.document.activeElement, ui.next);
    assert.deepEqual(ui.calls, []);
    ui.cancel.click();
    await settled();
  }
});

test("folder refusal and start errors stay in Docker and one cancel ends the build attempt", async () => {
  const ui = await dockerPage();
  await ui.select();
  for (const [reason, text, detail] of [
    ["inside_repository", "kite is inside a repository", "/work"],
    ["other_folder", "kite’s repository is in another folder", ""],
    ["characters", "Docker cannot mount this folder", ""],
    ["link", "kite’s repository uses a link", ".git/hooks"],
    ["runs_here", "kite is running on this computer", ""],
    ["folder", "Collab cannot read kite", "<b>denied</b>"],
  ]) {
    await ui.answer("docker_pick", { ...dockerFolder, trouble: { reason, detail } });
    assert.equal(ui.dialog.dataset.step, "folder_error");
    assert.equal(ui.el("docker-notice").firstChild.textContent, text);
    assert(!ui.el("docker-notice").querySelector("b b"));
    assert.equal(ui.document.activeElement, ui.next);
    ui.next.click();
    assert(!ui.dialog.open, "the system picker has no modal behind it");
  }
  await ui.answer("docker_pick", dockerFolder);
  assert.equal(ui.dialog.dataset.step, "confirm");
  assert(!ui.el("docker-limits").hidden);
  assert.equal(ui.document.activeElement, ui.next);
  ui.next.click();
  assert.deepEqual({ ...ui.calls[0].args.target }, { folder: "/work/kite" });
  await ui.answer("docker_start");
  for (const line of ["one", "two", "three", "four"]) ui.step({ step: "building", line });
  assert.deepEqual(Array.from(ui.el("docker-lines").children, line => line.textContent), ["two", "three", "four"]);
  assert.equal(ui.dialog.dataset.step, "building");
  assert.equal(ui.document.activeElement, ui.cancel);
  ui.step({ step: "failed", reason: "build", detail: "build · exit 1 · No network" });
  assert.equal(ui.dialog.dataset.step, "failed");
  assert.equal(ui.el("docker-notice").firstChild.textContent, "The image did not build");
  ui.next.click();
  const { attempt } = ui.calls[0].args;
  await ui.answer("docker_start");
  ui.step({ step: "building", line: "once" });
  ui.cancel.click();
  assert.equal(ui.calls[0].args.attempt, attempt);
  await ui.answer("docker_cancel");
  ui.step({ step: "starting" });
  assert.equal(ui.dialog.open, false, "a cancelled build cannot reopen the dialog");
  assert(ui.el("docker-projects").hidden);
});

test("Docker confirms Stop, Restart and Remove and keeps the volume by default", async () => {
  const ui = await dockerPage([dockerRow("kite", { state: "running", replaced: ".git/config" }), dockerRow("moss")]);
  const button = name => ui.el("docker-rows").querySelector(`button[aria-label="${name}"]`);
  assert.equal(ui.el("docker-rows").querySelector(".project-status").textContent, "Not protected");
  assert.deepEqual(Array.from(ui.el("docker-rows").querySelectorAll("li:first-child .stop-project"), button => button.textContent), ["Restart", "Stop"]);
  button("Restart kite").click();
  assert.equal(ui.document.activeElement, ui.cancel);
  assert.equal(ui.el("docker-detail").querySelector("code").textContent, ".git/config");
  ui.cancel.click();
  await settled();
  assert.deepEqual(ui.calls, []);
  await ui.refresh([dockerRow("kite", { state: "running", replaced: ".git/config.worktree" }), dockerRow("moss")]);
  button("Restart kite").click();
  assert.equal(ui.el("docker-detail").querySelector("code").textContent, ".git/config.worktree");
  ui.next.click();
  assert.equal(ui.calls[0].args.project, "kite");
  await ui.answer("docker_restart");
  await ui.answer("recent_list");
  await ui.refresh([dockerRow("kite", { state: "running" }), dockerRow("moss")]);
  assert.equal(ui.el("docker-rows").querySelector(".project-status").textContent, "Running");
  button("Stop kite").click();
  assert.equal(ui.document.activeElement, ui.cancel);
  assert.equal(ui.next.textContent, "Stop project");
  ui.next.click();
  assert.equal(ui.calls[0].args.project, "kite");
  await ui.answer("docker_stop");
  await ui.answer("recent_list");

  for (const volume of [false, true]) {
    button("Remove moss from the list").click();
    const box = ui.el("docker-volume");
    assert.equal(ui.document.activeElement, ui.cancel);
    assert(!box.checked);
    if (volume) box.click();
    assert.equal(ui.next.textContent, volume ? "Remove and delete" : "Remove");
    assert.equal(ui.next.classList.contains("danger"), volume);
    ui.next.click();
    assert.deepEqual({ ...ui.calls[0].args }, { project: "moss", volume });
    await ui.answer("docker_remove", []);
    await ui.answer("recent_list");
  }
  ui.el("docker-rows").querySelector("li:last-child .project-row").click();
  assert.deepEqual({ ...ui.calls[0].args.target }, { project: "moss" });
  await ui.answer("docker_start");
  ui.step({ step: "opened" });
  assert.equal(ui.dialog.open, false);
  assert.deepEqual(ui.calls, []);
});

test("an unconfirmed Docker stop keeps the remedy in the Stop dialog", async () => {
  const detail = "rm · exit 125 · Cannot remove <container>.\nInternal line.";
  const trouble = { reason: "stop", detail };
  const ui = await dockerPage([dockerRow("kite", { trouble, stop_failed: true })]);
  const row = ui.el("docker-rows");
  assert.equal(row.querySelector(".project-status").textContent, "Stop not confirmed");
  assert.deepEqual(Array.from(row.querySelectorAll("button:not(.project-row)"), button => button.textContent), ["Stop"]);
  row.querySelector(".stop-project").click();
  assert.equal(ui.next.textContent, "Stop project");
  assert.equal(ui.document.activeElement, ui.cancel);
  const notice = ui.el("docker-notice");
  assert.deepEqual(Array.from(notice.children, part => part.textContent), ["Collab could not confirm that kite stopped", "Stop it again.", detail.split("\n")[0]]);
  assert(!notice.querySelector("container"));
  assert.equal(notice.nextElementSibling, ui.el("docker-detail"));
  ui.cancel.click();
  await settled();
  assert.deepEqual(ui.calls, []);

  await ui.refresh([dockerRow("kite", { state: "stopping", trouble, stop_failed: true })]);
  assert.equal(row.querySelector(".project-status").textContent, "Stopping…");
  assert(!row.querySelector(".stop-project, .remove-project"));
  await ui.refresh([dockerRow("kite")]);
  assert(row.querySelector(".remove-project"));
  assert(!row.querySelector(".project-status"));
});

test("Docker displays remaining worktree paths and commands as text", async () => {
  const ui = await dockerPage([dockerRow("moss")]);
  ui.el("docker-rows").querySelector(".remove-project").click();
  ui.next.click();
  const path = "/home/collab/<b>worktree</b>";
  const command = `git worktree remove --force --force -- '${path}'`;
  await ui.answer("docker_remove", [{ path, command }]);
  await ui.answer("recent_list");
  assert.equal(ui.dialog.dataset.step, "removed");
  assert.equal(ui.cancel.textContent, "Close");
  assert.equal(ui.el("docker-notice").dataset.tone, "warning");
  assert.match(ui.el("docker-notice").textContent, /Run these in a terminal on this computer:/);
  const row = ui.el("docker-left").firstElementChild;
  assert.equal(row.firstChild.textContent, path);
  assert.equal(row.querySelector("code").textContent, command);
  assert(!row.querySelector("a, b, button"));
  assert.deepEqual(ui.calls, []);
});

test("Docker remove errors give a remedy and only let the person close the result", async () => {
  const ui = await dockerPage([dockerRow("moss")]);
  for (const [reason, title, remedy] of [
    ["not_running", "Docker is not running", "Start Docker, then try again."],
    ["other_engine", "moss was started on another Docker engine", "Switch Docker back to that engine, or remove moss without deleting its Docker volume."],
    ["stop", "The project is still in the list", "Remove it again."],
  ]) {
    ui.el("docker-rows").querySelector(".remove-project").click();
    ui.next.click();
    ui.calls.shift().reject({ reason, detail: "One line\nA second line" });
    await settled();
    await ui.answer("recent_list");
    assert.equal(ui.dialog.dataset.step, "remove_error");
    assert.equal(ui.cancel.textContent, "Close");
    assert.equal(ui.el("docker-notice").firstChild.textContent, title);
    assert.equal(ui.el("docker-notice").children[1].textContent, remedy);
    assert.equal(ui.el("docker-notice").querySelector(".notice-detail").textContent, "One line");
    ui.cancel.click();
    await settled();
  }
});

const trialProjects = count => Array.from({ length: count }, (_, i) => {
  const state = i === 7 ? "running" : i === 6 ? "missing" : "stopped";
  return { id: `${i}`, name: `Trial ${i + 1}`, path: `/trial/${i + 1}`, state, status: state };
});

test("recent projects fold without hiding active projects or changing the remote lists", async () => {
  const { window, answer, calls } = await page(trialProjects(12), ["https://group.invalid"]);
  const { document } = window;
  const toggle = document.getElementById("projects-toggle");
  const names = () => [...document.querySelectorAll("#project-rows .project-name")].map(row => row.textContent);
  const folded = ["Trial 1", "Trial 2", "Trial 3", "Trial 4", "Trial 5", "Trial 8"];
  assert.deepEqual(names(), folded);
  assert.equal(document.getElementById("projects-count").textContent, "12 projects");
  assert.equal(toggle.textContent, "Show all 12 projects");
  assert.equal(toggle.getAttribute("aria-controls"), "project-rows");
  assert.equal(toggle.getAttribute("aria-expanded"), "false");
  assert.equal(toggle.tabIndex, 0);
  toggle.focus();
  toggle.click();
  assert.equal(names().length, 12);
  assert.equal(toggle.textContent, "Show fewer");
  assert.equal(toggle.getAttribute("aria-expanded"), "true");
  window.dispatchEvent(new window.Event("focus"));
  await answer("recent_list");
  assert.equal(names().length, 12);
  assert.equal(document.activeElement, toggle);
  toggle.click();
  assert.deepEqual(names(), folded);
  assert.equal(document.querySelectorAll("#host-rows li").length, 1);
  assert.equal(document.querySelectorAll("#address-rows li").length, 1);
  const ssh = document.querySelector("#host-rows button");
  const address = document.querySelector("#address-rows button");
  assert.equal(toggle.compareDocumentPosition(ssh), window.Node.DOCUMENT_POSITION_FOLLOWING);
  assert.equal(ssh.compareDocumentPosition(address), window.Node.DOCUMENT_POSITION_FOLLOWING);
  assert.deepEqual(calls, []);
});

test("recent projects have no toggle when every row already shows", async () => {
  for (const projects of [trialProjects(5), trialProjects(12).map(project => ({ ...project, state: "starting" }))]) {
    const { window } = await page(projects);
    assert.equal(window.document.querySelectorAll("#project-rows li").length, projects.length);
    assert.equal(window.document.getElementById("projects-toggle").hidden, true);
  }
});

test("a press while the list refreshes waits for the refresh", async () => {
  const { window, calls, answer, remove } = await page();
  window.dispatchEvent(new window.Event("focus"));
  remove();
  remove();
  await answer("recent_list");
  await answer("ssh_remove");
  await answer("recent_list");
  assert.deepEqual(calls, [], "two presses are one action");
});

test("the empty bar moves the window only while it has room for the window's buttons", async () => {
  const { window } = await page();
  const { document } = window;
  const sent = [];
  for (const name of ["show-tabs", "window-drag", "window-zoom"]) window.addEventListener(name, () => sent.push(name));
  const bar = document.querySelector(".projects-bar"), show = document.getElementById("show-tabs"), dialog = document.getElementById("stop-dialog");
  bar.getBoundingClientRect = () => ({ bottom: 44 });
  /** A press at `clientX`, and its release at `up`. Returns whether the page takes the press from the focus. */
  function press(target, detail, { clientX = 300, up = clientX, clientY = 20, button = 0 } = {}) {
    const send = (kind, clientX) => target.dispatchEvent(new window.MouseEvent(kind, { bubbles: true, cancelable: true, detail, clientX, clientY, button }));
    const free = send("mousedown", clientX);
    send("mouseup", up);
    return !free;
  }
  const events = () => sent.splice(0);

  document.documentElement.style.setProperty("--cb-window-controls", "0px");
  assert.equal(press(bar, 1), false);
  press(bar, 2);
  assert.deepEqual(events(), [], "a window with a title bar");

  document.documentElement.style.setProperty("--cb-window-controls", "88px");
  assert.equal(press(bar, 1), true);
  press(bar, 2);
  assert.deepEqual(events(), ["window-drag", "window-zoom"]);
  press(dialog, 1);
  assert.deepEqual(events(), ["window-drag"], "the shade of a dialog");
  press(bar, 2, { up: 320 });
  press(bar, 3);
  press(bar, 1, { button: 2 });
  press(bar, 1, { clientY: 44 });
  press(show, 1);
  press(dialog.querySelector("form"), 1);
  assert.deepEqual(events(), []);

  show.click();
  assert.deepEqual(events(), ["show-tabs"]);
});

test("a press while another action runs does nothing", async () => {
  const { window, calls, answer, remove } = await page();
  window.document.querySelector(".open-folder").click();
  remove();
  await answer("recent_pick");
  await answer("recent_list");
  assert.deepEqual(calls, []);
});
