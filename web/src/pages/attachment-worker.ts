// Keep decoding and re-encoding off the thread that handles keys.
const sourceLimit = 32 << 20;
const pixelLimit = 40_000_000;
const edge = 2048;
const png = "image/png", jpeg = "image/jpeg";

function header(buffer: ArrayBuffer): [type: string, width: number, height: number] | undefined {
  const bytes = new Uint8Array(buffer), view = new DataView(buffer);
  const tag = (at: number, name: string) => [...name].every((c, i) => bytes[at + i] === c.charCodeAt(0));
  if (bytes.length >= 24 && bytes[0] === 137 && tag(1, "PNG\r\n\x1a\n") && tag(12, "IHDR")) {
    return [png, view.getUint32(16), view.getUint32(20)];
  }
  if (bytes.length >= 10 && (tag(0, "GIF87a") || tag(0, "GIF89a"))) {
    return ["image/gif", view.getUint16(6, true), view.getUint16(8, true)];
  }
  if (bytes.length >= 30 && tag(0, "RIFF") && tag(8, "WEBP")) {
    const triple = (at: number) => bytes[at] + 256 * bytes[at + 1] + 65536 * bytes[at + 2];
    if (tag(12, "VP8X")) return ["image/webp", triple(24) + 1, triple(27) + 1];
    if (tag(12, "VP8L") && bytes[20] === 0x2f) {
      const bits = view.getUint32(21, true);
      return ["image/webp", (bits & 0x3fff) + 1, ((bits >>> 14) & 0x3fff) + 1];
    }
    if (tag(12, "VP8 ") && bytes[23] === 0x9d && bytes[24] === 1 && bytes[25] === 0x2a) {
      return ["image/webp", view.getUint16(26, true) & 0x3fff, view.getUint16(28, true) & 0x3fff];
    }
  }
  if (bytes[0] === 0xff && bytes[1] === 0xd8) {
    // Frame headers precede the entropy-coded scan. Bound each segment by its declared length.
    for (let at = 2; at + 3 < bytes.length;) {
      if (bytes[at++] !== 0xff) return;
      while (bytes[at] === 0xff) at++;
      if (at + 2 >= bytes.length) return;
      const marker = bytes[at++];
      if (marker === 0xd9 || marker === 0xda) return;
      const size = view.getUint16(at);
      if (size < 2 || at + size > bytes.length) return;
      if (marker >= 0xc0 && marker <= 0xcf && ![0xc4, 0xc8, 0xcc].includes(marker) && size >= 8) {
        return [jpeg, view.getUint16(at + 5), view.getUint16(at + 3)];
      }
      at += size;
    }
  }
}

async function prepare(file: File, limit: number) {
  if (file.size > sourceLimit) throw Error("Images must be 32 MiB or smaller.");
  const info = header(await file.arrayBuffer());
  if (!info) throw Error("Use a valid PNG, JPEG, GIF or WebP image.");
  const [type, width, height] = info;
  if (!width || !height || width * height > pixelLimit) throw Error("This image has too many pixels.");
  const source = file.slice(0, file.size, type);
  const image = await createImageBitmap(source);
  try {
    if ((type === png || type === jpeg) && file.size <= limit) return source;
    const scale = Math.min(1, edge / Math.max(image.width, image.height));
    const canvas = new OffscreenCanvas(Math.max(1, Math.round(image.width * scale)), Math.max(1, Math.round(image.height * scale)));
    const ctx = canvas.getContext("2d");
    if (!ctx) throw Error("Could not resize the image.");
    ctx.drawImage(image, 0, 0, canvas.width, canvas.height);
    const resized = await canvas.convertToBlob({ type: png });
    if (resized.size <= limit) return resized;
    ctx.globalCompositeOperation = "destination-over";
    ctx.fillStyle = "white";
    ctx.fillRect(0, 0, canvas.width, canvas.height);
    const compact = await canvas.convertToBlob({ type: jpeg, quality: 0.82 });
    if (compact.size <= limit) return compact;
    throw Error("The resized image still exceeds the attachment limit.");
  } finally {
    image.close();
  }
}

self.onmessage = async ({ data }: MessageEvent<{ file: File; limit: number }>) => {
  try {
    self.postMessage({ image: await prepare(data.file, data.limit) });
  } catch (error) {
    self.postMessage({ error: error instanceof DOMException ? "Could not decode this image." : (error as Error).message });
  }
};
