import type { AttachmentAccess } from "./live";
import { localPost } from "./local-post";

export async function readImagePreview(access: AttachmentAccess, path: string, signal: AbortSignal) {
  const result = await fetch("/image-preview", {
    ...localPost, cache: "no-store", signal,
    headers: { "Content-Type": "application/json", "X-Collab-Image-Preview": access.token },
    body: JSON.stringify({ path }),
  });
  if (!result.ok) {
    if (result.status === 413) throw new Error("This image is too large to preview.");
    if (result.status === 415) throw new Error("This file is not a supported image.");
    if (result.status === 404) throw new Error("Image not found or not readable.");
    throw new Error("Could not open this image.");
  }
  const size = Number(result.headers.get("Content-Length"));
  if (!Number.isSafeInteger(size) || size <= 0 || size > access.max_bytes) throw new Error("Invalid image size.");
  const bytes = await result.arrayBuffer();
  if (bytes.byteLength !== size) throw new Error("Could not read this image.");
  return new Uint8Array(bytes);
}
