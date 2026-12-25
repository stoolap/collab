import type { AttachmentAccess } from "../link/live";
import { filePost } from "../link/local-post";
import type { FileUpload } from "../tsp/input/fields";
import AttachmentWorker from "./attachment-worker?worker";

export class Attachments {
  #batch?: { field: string; stop: AbortController };
  #upload?: FileUpload;
  #watchers = new Set<() => void>();
  #worker?: Worker;

  constructor(private readonly grant: AttachmentAccess | undefined, private readonly notice: (text: string) => void,
    private readonly uploadChanged?: (upload?: FileUpload, complete?: boolean) => void) {}

  subscribe = (notify: () => void) => { this.#watchers.add(notify); return () => { this.#watchers.delete(notify); }; };
  uploading = () => this.#upload;

  #show(upload?: FileUpload, complete = false) {
    this.#upload = upload;
    for (const notify of this.#watchers) notify();
    this.uploadChanged?.(upload, complete);
  }

  pending(field: string) { return this.#batch?.field === field; }

  wait(field: string) {
    if (!this.pending(field)) return false;
    this.notice("Wait for the image to finish uploading, then send again.");
    return true;
  }

  cancel(message?: string) {
    if (!this.#batch) return false;
    const { stop } = this.#batch;
    this.#batch = undefined;
    stop.abort();
    this.#show();
    if (message) this.notice(message);
    return true;
  }

  /** Start the image worker, or keep the one that runs. The server forbids caching, so each new worker loads its script again. */
  load() {
    if (this.#worker || !this.grant) return;
    this.#worker = new AttachmentWorker();
    this.#worker.onerror = () => this.#unload();
  }

  #unload() {
    this.#worker?.terminate();
    this.#worker = undefined;
  }

  /** Stop the upload and the worker with the page's link. */
  close() {
    const interrupted = this.cancel();
    this.#unload();
    return interrupted;
  }

  // One batch runs at a time and prepares its files in order, so the worker has at most one file.
  #prepare(file: File, limit: number, signal: AbortSignal): Promise<Blob> {
    return new Promise((resolve, reject) => {
      signal.throwIfAborted();
      this.load();
      const worker = this.#worker!;
      const abort = () => { this.#unload(); reject(signal.reason); };
      const done = () => signal.removeEventListener("abort", abort);
      signal.addEventListener("abort", abort, { once: true });
      worker.onmessage = ({ data }: MessageEvent<{ image?: Blob; error?: string }>) => {
        done();
        if (data.image) resolve(data.image);
        else reject(Error(data.error ?? "Could not prepare the image."));
      };
      worker.onerror = () => { done(); this.#unload(); reject(Error("Could not prepare the image.")); };
      worker.postMessage({ file, limit });
    });
  }

  async add(field: string, files: readonly File[], current: () => boolean, insert: (path: string) => boolean) {
    const grant = this.grant;
    if (!grant) return this.notice("Restart Collab to attach images from this browser.");
    if (this.#batch) return this.notice("Wait for the current image upload.");
    const batch = { field, stop: new AbortController() };
    this.#batch = batch;
    const { signal } = batch.stop;
    const valid = () => {
      if (signal.aborted) return false;
      if (current()) return true;
      this.notice("Image attachment canceled because the editor changed.");
      return false;
    };
    let placedCount = 0;
    try {
      for (const [i, file] of files.entries()) {
        if (!valid()) break;
        const name = file.name || "Pasted image";
        this.#show({ field, name, index: i + 1, total: files.length });
        try {
          const image = await this.#prepare(file, grant.max_bytes, signal);
          if (!valid()) break;
          const reply = await filePost(grant, "/attachment", {
            credentials: "omit", signal, body: image,
            headers: { "X-Collab-Attachment": grant.token },
          });
          if (!reply.ok) {
            if (reply.status === 413) throw Error("The image exceeds the attachment limit.");
            throw Error("Could not upload the image.");
          }
          const { path } = await reply.json() as { path?: unknown };
          if (typeof path !== "string" || !path) throw Error("Collab did not return an attachment path.");
          if (!valid()) break;
          // The draft takes the image once the program has shown its last edit, such as the previous image's mark.
          const until = Date.now() + 5000;
          let placed = false;
          while (valid() && !(placed = insert(path))) {
            if (Date.now() >= until) throw Error("Wait for your draft to update, then attach the image again.");
            await new Promise(resolve => setTimeout(resolve, 50));
          }
          if (!placed) break;
          placedCount++;
        } catch (error) {
          if (signal.aborted) break;
          this.uploadChanged?.();
          this.notice(`${name}: ${error instanceof Error ? error.message : "Could not attach the image."}`);
        }
      }
    } finally {
      if (this.#batch === batch) {
        this.#batch = undefined;
        this.#show(undefined, placedCount === files.length);
      }
    }
  }
}
