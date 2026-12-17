import { createContext, useCallback, useContext, useSyncExternalStore } from "react";
import { object } from "../../engine";
import { parseSvg } from "./svg";

const maxBlob = 16 * 1024 * 1024;
const maxSvg = 256 * 1024;
const maxSide = 4096;
const maxCache = 4 * maxBlob;
const base64 = /^[a-zA-Z0-9+/]*={0,2}$/;
const blobId = /^[a-f0-9]{64}$/;

type Dimensions = { width: number; height: number };
type Mime = "image/png" | "image/gif" | "image/jpeg" | "image/webp";
export type Asset = Dimensions & { src: string; svg?: Element };
export type LoadImagePath = (path: string, signal: AbortSignal) => Promise<Uint8Array<ArrayBuffer>>;
export const ImagePathLoader = createContext<LoadImagePath | undefined>(undefined);

function raster(bytes: Uint8Array): (Dimensions & { mime: Mime }) | undefined {
  const view = new DataView(bytes.buffer);
  const signature = (start: number, value: string) => [...value].every((char, i) => bytes[start + i] === char.charCodeAt(0));
  if (bytes.length >= 24 && signature(0, "\x89PNG\r\n\x1a\n") && signature(12, "IHDR")) {
    return { mime: "image/png", width: view.getUint32(16), height: view.getUint32(20) };
  }
  if (bytes.length >= 10 && (signature(0, "GIF89a") || signature(0, "GIF87a"))) {
    return { mime: "image/gif", width: view.getUint16(6, true), height: view.getUint16(8, true) };
  }
  if (bytes.length >= 25 && signature(0, "RIFF") && signature(8, "WEBP")) {
    const u24 = (i: number) => view.getUint16(i, true) + (bytes[i + 2] << 16);
    if (bytes.length >= 30 && signature(12, "VP8X")) return { mime: "image/webp", width: u24(24) + 1, height: u24(27) + 1 };
    if (bytes.length >= 30 && signature(12, "VP8 ") && signature(23, "\x9d\x01\x2a")) {
      return { mime: "image/webp", width: view.getUint16(26, true) & 0x3fff, height: view.getUint16(28, true) & 0x3fff };
    }
    if (signature(12, "VP8L") && bytes[20] === 0x2f) {
      const bits = view.getUint32(21, true);
      return { mime: "image/webp", width: (bits & 0x3fff) + 1, height: ((bits >>> 14) & 0x3fff) + 1 };
    }
  }
  if (signature(0, "\xff\xd8")) for (let i = 2; i + 3 < bytes.length && bytes[i] === 0xff;) {
    const mark = bytes[i + 1];
    if (mark === 0xff) { i++; continue; }
    if (mark === 0xda || mark === 0xd9 || !mark) break;
    const size = view.getUint16(i + 2);
    if (size < 2 || i + 2 + size > bytes.length) break;
    if (mark >= 0xc0 && mark <= 0xcf && ![0xc4, 0xc8, 0xcc].includes(mark) && size >= 8) {
      return { mime: "image/jpeg", width: view.getUint16(i + 7), height: view.getUint16(i + 5) };
    }
    i += 2 + size;
  }
}

const validRaster = (w: number, h: number) => w > 0 && h > 0 && w <= maxSide && h <= maxSide;
// Content images use blob addresses; the store revokes each address on close.
const source = (mime: string, bytes: Uint8Array<ArrayBuffer>) => URL.createObjectURL(new Blob([bytes], { type: mime }));

export async function decodeRaster(bytes: Uint8Array<ArrayBuffer>, bitmap = raster(bytes)): Promise<Asset | undefined> {
  if (!bitmap || !validRaster(bitmap.width, bitmap.height)) return;
  const src = source(bitmap.mime, bytes);
  try {
    const image = new Image();
    image.src = src;
    await image.decode();
    if (validRaster(image.naturalWidth, image.naturalHeight)) return { src, width: image.naturalWidth, height: image.naturalHeight };
  } catch {
    // Invalid image bytes.
  }
  URL.revokeObjectURL(src);
}

/** Blob IDs and subscriptions are shared by surfaces of one mounted program. */
export class Blobs {
  #entries = new Map<string, Asset | null>();
  #pending = new Set<string>();
  #listeners = new Map<string, Set<() => void>>();
  #bytes = 0;
  #reading = 0;
  #closed = false;

  get(id: string) { return this.#entries.get(id); }
  subscribe(id: string, notify: () => void) {
    if (!blobId.test(id)) return () => {};
    const listeners = this.#listeners.get(id) ?? new Set();
    this.#listeners.set(id, listeners);
    listeners.add(notify);
    return () => {
      listeners.delete(notify);
      if (!listeners.size) this.#listeners.delete(id);
    };
  }

  async accept(body: unknown, params: unknown) {
    if (this.#closed || !globalThis.crypto?.subtle || typeof body !== "string" || !body.length ||
      body.length % 4 !== 0 || body.length > Math.ceil(maxBlob / 3) * 4 || !base64.test(body)) return;
    const size = (body.length / 4) * 3 - (body.endsWith("==") ? 2 : body.endsWith("=") ? 1 : 0);
    if (size > maxBlob || this.#bytes + size > maxCache || this.#entries.size + this.#reading >= 512) return;
    let entry: Asset | null = null, id: string | undefined, src: string | undefined;
    this.#bytes += size;
    this.#reading++;
    try {
      const raw = atob(body);
      const bytes = new Uint8Array(raw.length);
      for (let i = 0; i < raw.length; i++) bytes[i] = raw.charCodeAt(i);
      const hash = await crypto.subtle.digest("SHA-256", bytes);
      const key = Array.from(new Uint8Array(hash), byte => byte.toString(16).padStart(2, "0")).join("");
      if (this.#closed || this.#entries.has(key) || this.#pending.has(key)) return;
      this.#pending.add(key);
      id = key;
      const bitmap = raster(bytes);
      if (bitmap) {
        entry = await decodeRaster(bytes, bitmap) ?? null;
        src = entry?.src;
      } else if (size <= maxSvg && (!object(params) || params.mime == null || params.mime === "image/svg+xml")) {
        const vector = parseSvg(new TextDecoder("utf-8", { fatal: true }).decode(bytes));
        if (vector) {
          const { svg, width, height, styled } = vector;
          // An <img> keeps the SVG in the browser's image context: no script, no request.
          src = source("image/svg+xml", bytes);
          entry = { src, width, height, svg: styled ? undefined : svg };
        }
      }
    } catch {
      // Invalid Base64, UTF-8 or undecodable image: keep the unavailable card.
    } finally {
      if (src && (!entry || this.#closed)) URL.revokeObjectURL(src);
      if (!this.#closed) {
        this.#reading--;
        if (!entry) this.#bytes -= size;
        if (id) {
          this.#pending.delete(id);
          this.#entries.set(id, entry);
          this.#listeners.get(id)?.forEach(notify => notify());
        }
      }
    }
  }

  close() {
    this.#closed = true;
    for (const entry of this.#entries.values()) if (entry) URL.revokeObjectURL(entry.src);
    this.#entries.clear();
    this.#pending.clear();
    this.#listeners.clear();
  }
}

export const BlobContext = createContext<Blobs | null>(null);

export function useBlob(value: unknown) {
  const store = useContext(BlobContext);
  const id = typeof value === "string" ? value : "";
  const subscribe = useCallback((notify: () => void) => store?.subscribe(id, notify) ?? (() => {}), [store, id]);
  return useSyncExternalStore(subscribe, () => store?.get(id));
}
