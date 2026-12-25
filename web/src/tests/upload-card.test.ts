// @vitest-environment jsdom
import { afterEach, expect, test, vi } from "vitest";
import { uploadCard } from "../pages/upload-card";

function fixture() {
  vi.useFakeTimers();
  const element = document.createElement("section");
  element.hidden = true;
  element.innerHTML = `<h2></h2><bdi></bdi><button aria-label="Close"></button><button class="upload-cancel"></button>`;
  const cancel = vi.fn();
  const stopLayout = vi.fn();
  const card = uploadCard(element, () => { element.hidden = false; return stopLayout; }, cancel);
  const file = (index = 1, total = 2) => ({ field: "composer", name: `Fixture ${index}.png`, index, total });
  return { ...card, element, file, stopLayout, cancel, wait: (ms: number) => vi.advanceTimersByTime(ms) };
}

afterEach(() => vi.useRealTimers());

test("a 200 ms upload never opens the card", () => {
  const f = fixture();
  f.update(f.file(1, 1));
  f.wait(200);
  f.update(undefined, true);
  f.wait(1000);
  expect(f.element.hidden).toBe(true);
});

test("a 300 ms upload opens at 250 ms and fills the line until at least 850 ms", () => {
  const f = fixture();
  f.update(f.file(1, 1));
  f.wait(249);
  expect(f.element.hidden).toBe(true);
  f.wait(1);
  expect(f.element.hidden).toBe(false);
  expect(f.element.querySelector("h2")?.textContent).toBe("Uploading image");
  f.wait(50);
  f.update(undefined, true);
  expect(f.element.hasAttribute("data-complete")).toBe(true);
  f.wait(549);
  expect(f.element.hidden).toBe(false);
  f.wait(1);
  expect(f.element.hidden).toBe(true);
  expect(f.stopLayout).toHaveBeenCalledOnce();
});

test("the card updates for the next file, but Close only dismisses this batch", () => {
  const f = fixture();
  f.update(f.file());
  f.wait(250);
  f.update(f.file(2, 3));
  expect(f.element.querySelector("h2")?.textContent).toBe("Uploading image 2 of 3");
  expect(f.element.querySelector("bdi")?.textContent).toBe("Fixture 2.png");
  f.element.querySelector<HTMLButtonElement>("[aria-label=Close]")!.click();
  f.update(f.file(3, 3));
  f.wait(2000);
  f.update(undefined, true);
  expect(f.cancel).not.toHaveBeenCalled();
  expect(f.element.hidden).toBe(true);
  f.update(f.file());
  f.wait(250);
  expect(f.element.hidden).toBe(false);
});

test.each([true, false])("consecutive batches preserve the first card and respect whether the second is still running (%s)", secondRunning => {
  const f = fixture();
  f.update(f.file(1, 1));
  f.wait(300);
  f.update(undefined, true);
  f.wait(10);
  f.update({ ...f.file(1, 1), name: "Second.png" });
  f.wait(270);
  if (!secondRunning) f.update(undefined, true);
  const cancel = f.element.querySelector<HTMLButtonElement>(".upload-cancel")!;
  expect(cancel.disabled).toBe(true);
  cancel.click();
  expect(f.cancel).not.toHaveBeenCalled();
  f.wait(269);
  expect(f.element.hidden).toBe(false);
  expect(f.element.hasAttribute("data-complete")).toBe(true);
  expect(f.element.querySelector("bdi")?.textContent).toBe("Fixture 1.png");
  f.wait(1);
  expect(f.element.hidden).toBe(!secondRunning);
  if (secondRunning) {
    expect(f.element.hasAttribute("data-complete")).toBe(false);
    expect(f.element.querySelector("bdi")?.textContent).toBe("Second.png");
    expect(cancel.disabled).toBe(false);
    cancel.click();
    expect(f.cancel).toHaveBeenCalledOnce();
  }
});

test("Cancel runs the batch cancel; failure and disconnect do not keep a card or timer", () => {
  const f = fixture();
  f.update(f.file());
  f.wait(250);
  f.element.querySelector<HTMLButtonElement>(".upload-cancel")!.click();
  expect(f.cancel).toHaveBeenCalledOnce();
  expect(f.element.hidden).toBe(true);
  f.update(f.file());
  f.wait(250);
  f.update();
  expect(f.element.hidden).toBe(true);
  f.update(f.file());
  f.close();
  f.wait(350);
  expect(f.element.hidden).toBe(true);
});
