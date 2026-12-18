// Same-origin POSTs need their Origin even if a proxy sets the document's policy to no-referrer.
export const localPost = { method: "POST", mode: "same-origin", redirect: "error", referrerPolicy: "strict-origin" } as const;
