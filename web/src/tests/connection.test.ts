// @vitest-environment jsdom
import { readFileSync } from "node:fs";
import { afterEach, expect, test, vi } from "vitest";
import { connectionPanel, withoutAsking } from "../pages/connection";

test("only the navigation itself is silent about unsaved text", () => {
  const warn = (event: Event) => event.preventDefault();
  addEventListener("beforeunload", warn);
  const asks = () => !dispatchEvent(new Event("beforeunload", { cancelable: true }));
  try {
    expect(asks()).toBe(true);
    let during: boolean | undefined;
    withoutAsking(() => { during = asks(); });
    expect(during).toBe(false);
    expect(asks()).toBe(true);
    expect(() => withoutAsking(() => { throw new Error("refused"); })).toThrow("refused");
    expect(asks()).toBe(true);
  } finally {
    removeEventListener("beforeunload", warn);
  }
});

function scene() {
  const logo = readFileSync(process.env.COLLAB_WEB_LOGO ?? "../src/app/logo.svg", "utf8");
  const html = readFileSync("live.html", "utf8").replace("<!-- collab-logo -->", logo);
  const panel = new DOMParser().parseFromString(html, "text/html").querySelector<HTMLElement>("#connection")!;
  document.body.append(panel);
  const code = panel.querySelector<HTMLInputElement>("#code")!;
  const form = panel.querySelector<HTMLFormElement>("#pair")!;
  const submit = vi.fn(), reload = vi.fn();
  const view = connectionPanel(panel, submit, reload);
  const digits = (text: string) => {
    code.value = text;
    code.dispatchEvent(new Event("input"));
  };
  return { view, panel, code, form, submit, reload, digits };
}

afterEach(() => { document.body.replaceChildren(); vi.useRealTimers(); });

test("the pairing form has six slots and names and describes its focused input", () => {
  const { view, panel, form, code } = scene();
  view.status("code", "");
  expect(form.querySelectorAll(".code-slots span")).toHaveLength(6);
  expect(document.activeElement).toBe(code);
  expect(code.getAttribute("aria-label")).toBe("Six-digit connection code");
  expect(code.getAttribute("aria-describedby")).toBe("connection-hint connection-message");
  expect(panel.querySelector("#connection-message")?.getAttribute("role")).toBe("status");
  expect(panel.querySelector("#connection-title")?.textContent).toBe("Connect to this project");
  expect(code.inputMode).toBe("numeric");
});

test("each typed digit lights one sixth of the logo from the centre; deletion turns dots off", () => {
  const { view, panel, code, form, submit, digits } = scene();
  view.status("code", "");
  const dots = [...panel.querySelectorAll(".connection-logo circle")];
  expect(dots.length).toBeGreaterThan(0);
  const lit = () => dots.filter(dot => dot.hasAttribute("data-lit"));
  for (const n of [0, 1, 2, 3, 4, 5, 4, 6]) {
    digits("417902".slice(0, n));
    expect(lit()).toEqual(dots.slice(0, Math.round(dots.length * n / 6)));
  }
  expect(code.readOnly).toBe(true);
  expect(submit).toHaveBeenCalledExactlyOnceWith("417902");
  expect(form.hidden).toBe(false);
  expect(panel.querySelector("#connection-message")?.textContent).toBe("Checking the code…");
  expect(panel.querySelector(".connection-logo")?.hasAttribute("data-turn")).toBe(true);
  expect([...panel.querySelectorAll(".code-slots span")].map(slot => slot.textContent).join("")).toBe("417902");
  form.requestSubmit();
  expect(submit).toHaveBeenCalledTimes(1);
});

test("wrong code tints once, clears and refocuses; expired code includes the instructions", () => {
  vi.useFakeTimers();
  const { view, panel, code, digits } = scene();
  view.status("code", "");
  digits("417902");
  view.status("wrong", "Incorrect code. 3 tries left.");
  expect(panel.querySelector("#connection-message")?.textContent).toBe("Incorrect code. 3 tries left.");
  expect(code.getAttribute("aria-invalid")).toBe("true");
  expect(panel.querySelectorAll("circle[data-lit]")).toHaveLength(0);
  expect(panel.hasAttribute("data-rejecting")).toBe(true);
  vi.advanceTimersByTime(599);
  expect(code.value).toBe("417902");
  vi.advanceTimersByTime(1);
  expect(panel.hasAttribute("data-rejecting")).toBe(false);
  expect(code.value).toBe("");
  expect(document.activeElement).toBe(code);
  digits("417902");
  expect(code.getAttribute("aria-invalid")).toBe("false");
  view.status("expired", "That code is no longer available. No tries left for that code.");
  expect(panel.querySelector("#connection-message")?.textContent).toBe("That code is no longer available. No tries left for that code.");
  expect(panel.querySelector<HTMLElement>("#connection-hint")?.hidden).toBe(false);
  expect(code.value).toBe("");
});

test("an offered code waits for the form, is sent once, and only six digits count", () => {
  const { view, submit, code } = scene();
  view.status("connecting", "Connecting to the local group…");
  for (const bad of [undefined, null, 123456, "", "12345", "1234567", "123 456", "12345a", "123456\n", ["123456"]]) view.offer(bad);
  view.offer("417902");
  view.offer("246810");
  expect(submit).not.toHaveBeenCalled();
  view.status("code", "");
  expect(submit).toHaveBeenCalledExactlyOnceWith("417902");
  expect(code.readOnly).toBe(true);
  view.status("expired", "That code is no longer available. No tries left for that code.");
  view.offer("246810");
  expect(submit).toHaveBeenCalledTimes(1);
  expect(code.value).toBe("");
});

test("a waiting form sends an offered code at once", () => {
  const { view, submit, digits } = scene();
  view.status("code", "");
  digits("41");
  view.offer("bad");
  expect(submit).not.toHaveBeenCalled();
  view.offer("246810");
  expect(submit).toHaveBeenCalledExactlyOnceWith("246810");
});

test("a code offered while a wrong code is refused is sent once the form is ready", () => {
  vi.useFakeTimers();
  const { view, submit, digits } = scene();
  view.status("code", "");
  digits("417902");
  view.status("wrong", "Incorrect code. 3 tries left.");
  view.offer("246810");
  vi.advanceTimersByTime(599);
  expect(submit).toHaveBeenCalledExactlyOnceWith("417902");
  vi.advanceTimersByTime(1);
  expect(submit.mock.calls).toEqual([["417902"], ["246810"]]);
  vi.runAllTimers();
  expect(submit).toHaveBeenCalledTimes(2);
});

test.each(["connecting", "wrong"] as const)("a page that connects drops a code that waits while it is %s", state => {
  vi.useFakeTimers();
  const { view, submit } = scene();
  view.status(state, "");
  view.offer("417902");
  view.hide();
  vi.runAllTimers();
  view.status("code", "");
  expect(submit).not.toHaveBeenCalled();
});

test("the hidden form gives the focus up at once, so the message box can take it", () => {
  const { view, code, digits } = scene();
  view.status("code", "");
  digits("417902");
  expect(document.activeElement).toBe(code);
  view.hide();
  expect(document.activeElement).toBe(document.body);
});

test("a connected page takes no offered code", () => {
  const { view, submit } = scene();
  view.hide();
  view.offer("246810");
  view.status("code", "");
  expect(submit).not.toHaveBeenCalled();
});

test("connecting, terminal errors, and another tab show the relevant status and controls", () => {
  const { view, panel, form, reload } = scene();
  const title = panel.querySelector<HTMLElement>("#connection-title")!;
  const message = panel.querySelector<HTMLElement>("#connection-message")!;
  const hint = panel.querySelector<HTMLElement>("#connection-hint")!;
  const useHere = panel.querySelector<HTMLButtonElement>("#connection-reload")!;
  const other = panel.querySelector<HTMLElement>("#connection-other")!;
  const notice = panel.querySelector<HTMLElement>("#connection-notice")!;
  const shown = () => Object.entries({ hint, other, notice, form, message, useHere }).filter(([, part]) => !part.hidden).map(([name]) => name);
  view.status("code", "");
  expect(shown()).toEqual(["hint", "form", "message"]);
  expect(hint.textContent).toBe("Get the code: type /web in Tern, or press Enter where collab web serve runs.");
  expect([...hint.querySelectorAll("kbd")].map(chip => chip.textContent)).toEqual(["/web", "Enter", "collab web serve"]);
  for (const text of ["Connecting to your group…", "Connecting to the local group…"]) {
    view.status("connecting", text);
    expect([title.textContent, message.textContent]).toEqual(["Connect to this project", text]);
    expect(shown()).toEqual(["message"]);
    expect(panel.querySelector(".connection-logo")?.hasAttribute("data-loop")).toBe(true);
  }
  view.status("retrying", "Connection lost. Reconnecting…");
  expect([title.textContent, message.textContent, shown()]).toEqual(["Connection lost", "Reconnecting…", ["message"]]);
  for (const text of ["The group has ended", "Your group is not at this address", "The group sent an invalid message"]) {
    view.status("ended", text);
    expect(title.textContent).toBe(text);
    expect(hint.textContent).toBe("Start Collab in the project again, then get a new code: type /web in Tern, or press Enter where collab web serve runs.");
    expect(shown()).toEqual(["hint"]);
    expect(panel.querySelector(".connection-logo")?.hasAttribute("data-loop")).toBe(false);
  }
  view.status("reload-page", "Could not reconnect to the project.");
  expect([title.textContent, useHere.textContent, shown()]).toEqual(["Connection lost", "Reload project page", ["notice", "useHere"]]);
  view.status("other-tab", "This group is open in another tab");
  expect([title.textContent, useHere.textContent, shown()]).toEqual(["Open in another tab", "Use it here", ["other", "useHere"]]);
  useHere.click();
  expect(reload).toHaveBeenCalledOnce();
});

test("the page before pairing names no project, folder or computer", () => {
  const { view, panel } = scene();
  // The whole text a person or a script can read there, in the states a visitor without a code reaches.
  const read = () => [...panel.querySelectorAll<HTMLElement>("h1, p, b, span, button")]
    .filter(part => !part.closest("[hidden]") && !part.closest("[aria-hidden]") && !part.parentElement!.closest("p, button"))
    .map(part => part.textContent!.trim()).filter(Boolean);
  view.status("connecting", "Connecting to the local group…");
  expect(read()).toEqual(["Connect to this project", "Connecting to the local group…"]);
  view.status("code", "");
  expect(read()).toEqual(["Connect to this project", "Get the code: type /web in Tern, or press Enter where collab web serve runs."]);
  view.status("wrong", "Incorrect code. 3 tries left.");
  expect(read().at(-1)).toBe("Incorrect code. 3 tries left.");
});
