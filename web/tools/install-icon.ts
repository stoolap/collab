import { crc32, deflateSync } from "node:zlib";

const signature = Buffer.from("89504e470d0a1a0a", "hex");

function chunk(type: string, data: Buffer) {
  const bytes = Buffer.alloc(12 + data.length);
  bytes.writeUInt32BE(data.length);
  bytes.write(type, 4, "ascii");
  data.copy(bytes, 8);
  bytes.writeUInt32BE(crc32(bytes.subarray(4, -4)), bytes.length - 4);
  return bytes;
}

const rgb = (color: string) => [...Buffer.from(color.slice(1), "hex")];
const mix = (a: number, b: number, t: number) => Math.round(a + (b - a) * t);
const coverage = (distance: number) => Math.max(0, Math.min(1, .5 + distance));

// The Collab logo is made only of circles. Rasterize those circles at the output size.
// Keep the maskable background opaque and the logo inside the 80% safe circle.
// A tile smaller than the size leaves a clear margin around it, as macOS icons have.
// The logo's view box takes `mark` of the tile's width.
export function installIcon(svg: string, brand: string, dark: string, size: number, maskable: boolean, tile = size, mark = .69) {
  const box = svg.match(/viewBox="0 0 ([\d.]+) ([\d.]+)"/);
  const circles = [...svg.matchAll(/<circle cx="([\d.]+)" cy="([\d.]+)" r="([\d.]+)"\s*\/>/g)];
  if (!box || !circles.length || circles.length !== (svg.match(/<circle\b/g) ?? []).length) throw new Error("Expected the Collab circle logo.");
  const [, width, height] = box.map(Number);
  const center = size / 2;
  const scale = tile * mark / Math.max(width, height);
  const dots = circles.map(([, x, y, r]) => ({ x: (Number(x) - width / 2) * scale, y: (Number(y) - height / 2) * scale, r: Number(r) * scale }));
  if (maskable && dots.some(dot => Math.hypot(dot.x, dot.y) + dot.r + 1 > tile * .4)) throw new Error("Collab logo exceeds the maskable safe area.");

  const ink = rgb(brand), base = rgb(dark), top = rgb("#192c3c"), edge = rgb("#293f50");
  const stride = 1 + size * 4;
  const pixels = Buffer.alloc(stride * size);
  const radius = tile * .224, inset = tile * .0012 + (size - tile) / 2, edgeWidth = tile * .0024;
  for (let row = 0; row < size; row++) {
    const background = top.map((value, i) => mix(value, base[i], Math.min(1, Math.max(0, (row + .5 - (size - tile) / 2) / tile))));
    const dy = row + .5 - center;
    const visible = dots.filter(dot => Math.abs(dot.y - dy) <= dot.r + 1);
    for (let col = 0; col < size; col++) {
      const dx = col + .5 - center;
      const x = Math.abs(dx) - (center - radius - inset), y = Math.abs(dy) - (center - radius - inset);
      const distance = radius - Math.hypot(Math.max(x, 0), Math.max(y, 0)) - Math.min(Math.max(x, y), 0);
      const alpha = maskable ? 1 : coverage(distance);
      const stroke = maskable ? 0 : 1 - coverage(distance - edgeWidth);
      let mark = 0;
      for (const dot of visible) mark = Math.max(mark, coverage(dot.r - Math.hypot(dot.x - dx, dot.y - dy)));
      const at = row * stride + 1 + col * 4;
      for (let c = 0; c < 3; c++) pixels[at + c] = mix(mix(background[c], edge[c], stroke), ink[c], mark);
      pixels[at + 3] = Math.round(255 * alpha);
    }
  }
  const header = Buffer.alloc(13);
  header.writeUInt32BE(size);
  header.writeUInt32BE(size, 4);
  header[8] = 8;
  header[9] = 6; // RGBA.
  return Buffer.concat([signature, chunk("IHDR", header), chunk("IDAT", deflateSync(pixels)), chunk("IEND", Buffer.alloc(0))]);
}
