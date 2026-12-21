import type { AttachmentAccess } from "./live";

// Same-origin POSTs need their Origin even if a proxy sets the document's policy to no-referrer.
export const localPost = { method: "POST", mode: "same-origin", redirect: "error", referrerPolicy: "strict-origin" } as const;

export function filePost(access: AttachmentAccess, path: string, options: RequestInit) {
  const request = { ...localPost, ...options };
  return access.post ? access.post(path, request) : fetch(path, request);
}
