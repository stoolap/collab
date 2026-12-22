// @vitest-environment jsdom
import { act, cleanup, render, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, expect, test, vi } from "vitest";
import { legacyNotifyRoles, notifySwitch } from "../pages/notify-switch";
import { SystemNotices, texts } from "../pages/notify";
import { mountTsp } from "../tsp";

afterEach(cleanup);

function fixture(permission?: NotificationPermission, answer: NotificationPermission = "granted") {
  const local = { value: "never", getItem() { return this.value; }, setItem(_: string, value: string) { this.value = value; }, removeItem() { this.value = ""; } };
  class FakeNotice {
    static permission = permission;
    static requestPermission = vi.fn(async () => this.permission = answer);
  }
  const notices = new SystemNotices({ Notification: permission === undefined ? undefined : FakeNotice as unknown as typeof Notification,
    document, local, focus() {}, returned() {} });
  const enabled = vi.fn();
  const Switch = notifySwitch(notices, enabled)!;
  const view = render(<Switch />);
  const toggle = view.getByRole("switch", { name: "System notifications" });
  return { toggle, local, FakeNotice, enabled, description: () => document.getElementById(toggle.getAttribute("aria-describedby")!)! };
}

test("the bell enables notifications after Not now and turns them off by keyboard", async () => {
  const { toggle, local, enabled, FakeNotice, description } = fixture("default");
  const user = userEvent.setup();
  expect(FakeNotice.requestPermission).not.toHaveBeenCalled();
  expect(toggle.getAttribute("aria-checked")).toBe("false");
  expect(description().textContent).toBe("System notifications · Off");
  const offIcon = toggle.querySelector("svg")?.innerHTML;
  await user.tab();
  expect(document.activeElement).toBe(toggle);
  await user.keyboard("[Space]");
  expect(FakeNotice.requestPermission).toHaveBeenCalledOnce();
  expect(enabled).toHaveBeenCalledOnce();
  expect(toggle.getAttribute("aria-checked")).toBe("true");
  expect(description().textContent).toBe("System notifications · On");
  expect(toggle.querySelector("svg")?.innerHTML).not.toBe(offIcon);
  expect(local.value).toBe("on");
  await user.keyboard("[Enter]");
  expect(toggle.getAttribute("aria-checked")).toBe("false");
  expect(local.value).toBe("off");
  await user.click(toggle);
  expect(local.value).toBe("on");
  expect(FakeNotice.requestPermission).toHaveBeenCalledOnce();
});

test.each([["denied", texts.denied], [undefined, texts.unsupported]] as const)("the bell explains why it cannot toggle with %s permission", async (permission, reason) => {
  const { toggle, description, FakeNotice } = fixture(permission);
  expect(toggle.getAttribute("aria-disabled")).toBe("true");
  expect(toggle.getAttribute("aria-checked")).toBe("false");
  expect(description().textContent).toContain(reason);
  await userEvent.setup().click(toggle);
  expect(FakeNotice.requestPermission).not.toHaveBeenCalled();
  if (permission === "denied") {
    FakeNotice.permission = "granted";
    act(() => window.dispatchEvent(new Event("focus")));
    expect(toggle.hasAttribute("aria-disabled")).toBe(false);
    expect(description().textContent).toBe("System notifications · Off");
  }
});

test.each([["denied", texts.denied], ["default", texts.dismissed]] as const)("a failed press (%s) keeps the reason open", async (answer, reason) => {
  const { toggle, description, local, enabled } = fixture("default", answer);
  await userEvent.setup().click(toggle);
  await waitFor(() => expect(description().hasAttribute("data-notify-failed")).toBe(true));
  expect(toggle.getAttribute("aria-checked")).toBe("false");
  expect(description().textContent).toContain(reason);
  expect(local.value).toBe("never");
  expect(enabled).not.toHaveBeenCalled();
});

test("old recordings do not draw the notification row in Help", () => {
  const host = document.body.appendChild(document.createElement("main"));
  const tsp = mountTsp(host, { send() {}, roles: legacyNotifyRoles });
  try {
    act(() => {
      tsp.accept({ dir: "out", verb: "o", body: { id: "s" } });
      tsp.accept({ dir: "out", verb: "f", body: { sf: "s", s: 1, ops: [
        ["add", "layer", "s", null, { id: "layer", k: "col", c: [{ id: "help", k: "overlay", p: { head: "Help" }, c: [
          { id: "legacy-bell", k: "row", p: { role: "collab.notify" } },
          { id: "first-section", k: "section", p: { head: "Keys" } },
        ] }] }],
      ] } });
    });
    const root = host.firstElementChild!.shadowRoot!;
    expect(root.querySelector(".cb-ov-body")?.firstElementChild?.getAttribute("data-id")).toBe("first-section");
    expect(root.querySelector('[data-role="collab.notify"]')).toBeNull();
  } finally { act(() => tsp.dispose()); host.remove(); }
});
