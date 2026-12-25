import type { AttachmentAccess } from "./live";
import { filePost } from "./local-post";
import { IncompleteReply, readReply, whole } from "./refusal";

export async function readImagePreview(access: AttachmentAccess, path: string, signal: AbortSignal) {
  const result = await readReply(await filePost(access, "/image-preview", {
    cache: "no-store", signal,
    headers: { "Content-Type": "application/json", "X-Collab-Image-Preview": access.token },
    body: JSON.stringify({ path }),
  }));
  const size = Number(result.headers.get("Content-Length"));
  if (!Number.isSafeInteger(size) || size <= 0 || size > access.max_bytes) throw new Error("Invalid image size.");
  const bytes = await whole(result.arrayBuffer());
  if (bytes.byteLength !== size) throw new IncompleteReply("Could not read this image.");
  return new Uint8Array(bytes);
}
