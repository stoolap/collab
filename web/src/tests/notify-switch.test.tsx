// @vitest-environment jsdom
import { act, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { expect, test } from "vitest";
import { notifySwitch } from "../pages/notify-switch";
import { SystemNotices, texts } from "../pages/notify";
import { mountTsp } from "../tsp";

function fixture(permission?: NotificationPermission) {
  const local = { value: "never", getItem() { return this.value; }, setItem(_: string, value: string) { this.value = value; }, removeItem() { this.value = ""; } };
  let asked = 0, enabled = 0;
  class FakeNotice {
    static permission = permission;
    static async requestPermission() { asked++; return this.permission = "granted"; }
  }
  const notices = new SystemNotices({ Notification: permission === undefined ? undefined : FakeNotice as unknown as typeof Notification,
    document, local, focus() {}, returned() {} });
  const host = document.body.appendChild(document.createElement("main"));
  const sent: string[] = [];
  const tsp = mountTsp(host, { send(message) { if (message.verb === "k") sent.push(message.body.data); },
    roles: { "collab.notify": notifySwitch(notices, () => { enabled++; }) } });
  act(() => {
    tsp.accept({ dir: "out", verb: "o", body: { id: "s" } });
    tsp.accept({ dir: "out", verb: "f", body: { sf: "s", s: 1, ops: [
      ["add", "layer", "s", null, { id: "layer", k: "col", c: [
        { id: "layer.notify", k: "row", p: { role: "collab.notify" } },
      ] }],
    ] } });
  });
  const root = host.firstElementChild!.shadowRoot!;
  const toggle = root.querySelector<HTMLButtonElement>('button[role="switch"]')!;
  return { root, toggle, sent, local, FakeNotice, asked: () => asked, enabled: () => enabled,
    done() { act(() => tsp.dispose()); host.remove(); } };
}

test("Help can enable notifications after Not now, and the switch can turn them off by keyboard", async () => {
  const view = fixture("default");
  try {
    const { root, toggle, local } = view;
    const user = userEvent.setup();
    expect(view.asked()).toBe(0);
    expect(toggle.matches('[role="switch"][aria-checked="false"]')).toBe(true);
    expect(toggle.textContent).toBe("System notifications · Off");
    expect(toggle.querySelector('[aria-hidden="true"]')?.textContent).toBe("· Off");
    await waitFor(() => expect(root.activeElement).toBe(toggle));
    await user.keyboard("[Space]");
    expect(view.asked()).toBe(1);
    expect(view.enabled()).toBe(1);
    expect(toggle.getAttribute("aria-checked")).toBe("true");
    expect(local.value).toBe("on");
    await user.keyboard("[Enter]");
    expect(toggle.getAttribute("aria-checked")).toBe("false");
    expect(local.value).toBe("off");
    await user.click(toggle);
    expect(local.value).toBe("on");
    expect(view.asked()).toBe(1);
    expect(view.sent).toEqual([]);
  } finally { view.done(); }
});

test.each([["denied", texts.denied], [undefined, texts.unsupported]] as const)("Help shows why notifications stay off with %s permission", async (permission, reason) => {
  const view = fixture(permission);
  try {
    const { root, toggle, FakeNotice } = view;
    expect(toggle.disabled).toBe(true);
    expect(toggle.getAttribute("aria-checked")).toBe("false");
    expect(root.getElementById(toggle.getAttribute("aria-describedby")!)?.textContent).toBe(reason);
    await userEvent.setup().click(toggle);
    expect(view.asked()).toBe(0);
    if (permission === "denied") {
      FakeNotice.permission = "granted";
      act(() => window.dispatchEvent(new Event("focus")));
      expect(toggle.disabled).toBe(false);
      expect(toggle.hasAttribute("aria-describedby")).toBe(false);
      expect(toggle.getAttribute("aria-checked")).toBe("false");
    }
  } finally { view.done(); }
});
