import type { FileUpload } from "../tsp/input/fields";

const revealAfter = 250, shownFor = 600, fillFor = 120;

export function uploadCard(card: HTMLElement, reveal: () => (() => void) | undefined, cancel: () => void) {
  const title = card.querySelector("h2")!;
  const name = card.querySelector("bdi")!;
  let timer: ReturnType<typeof setTimeout> | undefined;
  let stopLayout: (() => void) | undefined;
  let shownAt = 0;

  function close() {
    clearTimeout(timer);
    stopLayout?.();
    stopLayout = undefined;
    card.hidden = true;
    card.removeAttribute("data-complete");
  }

  function update(upload?: FileUpload, complete = false) {
    if (!upload) {
      if (card.hidden || !complete) return close();
      card.setAttribute("data-complete", "");
      timer = setTimeout(close, Math.max(fillFor, shownAt + shownFor - performance.now()));
      return;
    }
    title.textContent = upload.total === 1 ? "Uploading image" : `Uploading image ${upload.index} of ${upload.total}`;
    name.textContent = upload.name;
    if (upload.index !== 1) return;
    close();
    timer = setTimeout(() => {
      stopLayout = reveal();
      shownAt = performance.now();
    }, revealAfter);
  }

  card.addEventListener("mousedown", event => event.preventDefault());
  card.querySelector("[aria-label=Close]")!.addEventListener("click", close);
  card.querySelector(".upload-cancel")!.addEventListener("click", () => { close(); cancel(); });
  return { update, close };
}
