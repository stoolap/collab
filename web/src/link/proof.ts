export const protocol = "collab-web.1";
export const proofHex = (value: unknown): value is string => typeof value === "string" && /^[0-9a-f]{64}$/.test(value);

const utf8 = new TextEncoder();
const fromHex = (hex: string) => Uint8Array.from({ length: hex.length / 2 }, (_, i) => Number.parseInt(hex.slice(i * 2, i * 2 + 2), 16));
const toHex = (bytes: Uint8Array) => Array.from(bytes, byte => byte.toString(16).padStart(2, "0")).join("");

export function nonce() { return toHex(crypto.getRandomValues(new Uint8Array(32))); }

function input(label: "server" | "tab", c: string, s: string, host: string, page: string) {
  const prefix = utf8.encode(`${protocol} ${label}\0`), authority = utf8.encode(host);
  const bytes = new Uint8Array(prefix.length + 64 + authority.length + 32);
  bytes.set(prefix);
  bytes.set(fromHex(c + s), prefix.length);
  bytes.set(authority, prefix.length + 64);
  bytes.set(fromHex(page), prefix.length + 64 + authority.length);
  return bytes;
}

/** Never sign on behalf of the tab until the peer has proven the current page and host. */
export async function answerProof(key: string, c: string, s: string, host: string, page: string, mac: string) {
  if (![key, c, s, page, mac].every(proofHex)) return;
  const hmac = await crypto.subtle.importKey("raw", fromHex(key), { name: "HMAC", hash: "SHA-256" }, false, ["sign", "verify"]);
  if (!await crypto.subtle.verify("HMAC", hmac, fromHex(mac), input("server", c, s, host, page))) return;
  return toHex(new Uint8Array(await crypto.subtle.sign("HMAC", hmac, input("tab", c, s, host, page))));
}
