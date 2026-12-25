import type { FileUpload } from "../tsp/input/fields";

const revealAfter = 250, shownFor = 600, fillFor = 120;

export function uploadCard(card: HTMLElement, reveal: () => (() => void) | undefined, cancel: () => void) {
  const title = card.querySelector("h2")!;
  const name = card.querySelector("bdi")!;
  const cancelButton = card.querySelector<HTMLButtonElement>(".upload-cancel")!;
  let revealTimer: ReturnType<typeof setTimeout> | undefined;
  let closeTimer: ReturnType<typeof setTimeout> | undefined;
  let pending: { upload: FileUpload; at: number } | undefined;
  let stopLayout: (() => void) | undefined;
  let shownAt = 0;

  function hide() {
    clearTimeout(closeTimer);
    stopLayout?.();
    stopLayout = undefined;
    card.hidden = true;
    card.removeAttribute("data-complete");
    cancelButton.disabled = false;
  }

  function close() {
    clearTimeout(revealTimer);
    pending = undefined;
    hide();
  }

  function draw(upload: FileUpload) {
    title.textContent = upload.total === 1 ? "Uploading image" : `Uploading image ${upload.index} of ${upload.total}`;
    name.textContent = upload.name;
  }

  function scheduleReveal() {
    clearTimeout(revealTimer);
    if (!pending || !card.hidden) return;
    const wait = pending.at - performance.now();
    if (wait > 0) {
      revealTimer = setTimeout(scheduleReveal, Math.ceil(wait));
      return;
    }
    draw(pending.upload);
    pending = undefined;
    stopLayout = reveal();
    shownAt = performance.now();
  }

  function dismiss() {
    hide();
    scheduleReveal();
  }

  function update(upload?: FileUpload, complete = false) {
    if (!upload) {
      clearTimeout(revealTimer);
      pending = undefined;
      if (card.hidden || cancelButton.disabled) return;
      if (!complete) return hide();
      card.setAttribute("data-complete", "");
      cancelButton.disabled = true;
      closeTimer = setTimeout(dismiss, Math.max(fillFor, shownAt + shownFor - performance.now()));
      return;
    }
    if (upload.index === 1) {
      pending = { upload, at: performance.now() + revealAfter };
      scheduleReveal();
    } else if (pending) pending.upload = upload;
    else if (!card.hidden && !cancelButton.disabled) draw(upload);
  }

  card.addEventListener("mousedown", event => event.preventDefault());
  card.querySelector("[aria-label=Close]")!.addEventListener("click", dismiss);
  cancelButton.addEventListener("click", () => { close(); cancel(); });
  return { update, close };
}
