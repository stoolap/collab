import { act } from "@testing-library/react";
import { afterEach } from "vitest";
import { parseRecording } from "../link/recording";
import { mountTsp } from "../tsp";
import { webReplayRoles } from "../tsp/role-names";

const cleanups: (() => void)[] = [];
afterEach(() => { for (const cleanup of cleanups.splice(0)) cleanup(); });

type MountOptions = Parameters<typeof mountTsp>[1];

export function isPaneReport(message: Parameters<MountOptions["send"]>[0]) {
  return message.verb === "e" && ["ack", "resize", "visible", "motion", "theme"].includes(message.body.ev);
}

export function fixture(records: string, renderers?: MountOptions["renderers"], options?: Omit<MountOptions, "send" | "renderers">) {
  const host = document.createElement("main");
  document.body.append(host);
  const sent: unknown[] = [];
  const tsp = mountTsp(host, { ...options, send: message => { if (!isPaneReport(message)) sent.push(message); }, renderers });
  const frames = [...parseRecording(records)].filter(frame => frame.dir === "out");
  act(() => { for (const frame of frames) tsp.accept(webReplayRoles(frame)); });
  const shadow = host.firstElementChild!.shadowRoot!;
  cleanups.push(() => { act(() => tsp.dispose()); host.remove(); });
  return { sent, shadow, node: (id: string) => shadow.querySelector<HTMLElement>(`[data-id="${id}"]`)!,
    frame: (s: number, ops: unknown[]) => act(() => tsp.accept({ dir: "out", verb: "f", body: { sf: "s1", s, ops } })) };
}
