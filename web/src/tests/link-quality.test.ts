import { afterEach, expect, test, vi } from "vitest";
import { LinkQuality } from "../pages/link-quality";

afterEach(() => vi.useRealTimers());

function fixture() {
  vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "performance"] });
  let hidden = false, confirmed = 0, sent = 0;
  let reply: ((ms: number) => void) | undefined;
  const probe = vi.fn((sample: (ms: number) => void) => { sent = performance.now(); reply = sample; return true; });
  const quality = new LinkQuality(probe, () => hidden, () => confirmed);
  const states: string[] = [];
  quality.subscribe(() => states.push(quality.snapshot().level));
  quality.start();
  return { quality, probe, states, reply(ms: number) { expect(reply).toBeDefined(); const sample = reply!; reply = undefined; sample(ms); },
    hide(value: boolean) { hidden = value; quality.visibility(); }, confirm(n: number) { confirmed = n; }, sinceSend: () => performance.now() - sent };
}

const step = (ms: number) => vi.advanceTimersByTime(ms);

test("three of five slow samples light the slot, and alternating samples do not flicker", () => {
  const f = fixture();
  step(1);
  f.reply(350);
  for (const ms of [250, 350, 250]) { step(2000); f.reply(ms); }
  expect(f.quality.snapshot().level).toBe("good");
  step(2000); f.reply(350);
  expect(f.quality.snapshot()).toEqual({ level: "slow", ms: 350 });
  for (const ms of [250, 350, 250, 350, 250, 350]) { step(2000); f.reply(ms); }
  expect(new Set(f.states)).toEqual(new Set(["slow"]));
});

test("very slow first recovers to slow, then low samples sustained for ten seconds turn it off", () => {
  const f = fixture();
  step(1); f.reply(1600);
  for (const ms of [1600, 1600]) { step(2000); f.reply(ms); }
  expect(f.quality.snapshot().level).toBe("very-slow");
  for (let n = 0; n < 5; n++) { step(2000); f.reply(690); }
  expect(f.quality.snapshot().level).toBe("very-slow");
  step(2000); f.reply(690);
  expect(f.quality.snapshot().level).toBe("slow");
  for (const ms of [100, 100, 100, 200, 100, 100, 100, 100, 100]) { step(2000); f.reply(ms); }
  expect(f.quality.snapshot().level).toBe("slow");
  step(2000); f.reply(100);
  expect(f.quality.snapshot().level).toBe("good");
  const count = f.probe.mock.calls.length;
  step(29_999 - f.sinceSend());
  expect(f.probe).toHaveBeenCalledTimes(count);
  step(1);
  expect(f.probe).toHaveBeenCalledTimes(count + 1);
});

test("only an unconfirmed numbered input accelerates probing and a hidden tab sends none", () => {
  const f = fixture();
  step(1); f.reply(1);
  f.quality.input(1);
  step(100);
  f.confirm(1);
  step(150);
  expect(f.probe).toHaveBeenCalledTimes(1);
  f.quality.input(2);
  step(250);
  step(1498);
  expect(f.probe).toHaveBeenCalledTimes(1);
  step(2);
  expect(f.probe).toHaveBeenCalledTimes(2);
  f.hide(true);
  f.reply(1600);
  step(90_000);
  expect(f.probe).toHaveBeenCalledTimes(2);
  f.hide(false);
  step(1);
  expect(f.probe).toHaveBeenCalledTimes(3);
  f.quality.stop(true);
  f.reply(1600);
  step(90_000);
  expect(f.quality.snapshot().level).toBe("lost");
  expect(f.probe).toHaveBeenCalledTimes(3);
});

test("the automatic allowance spans reconnects and renews after one hour", () => {
  const f = fixture();
  expect(f.quality.takeAutomaticNotice()).toBe(true);
  f.quality.stop(true);
  step(3_599_999);
  expect(f.quality.takeAutomaticNotice()).toBe(false);
  step(1);
  expect(f.quality.takeAutomaticNotice()).toBe(true);
});
