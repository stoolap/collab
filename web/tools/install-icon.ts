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

function png(size: number, pixels: Buffer) {
  const header = Buffer.alloc(13);
  header.writeUInt32BE(size);
  header.writeUInt32BE(size, 4);
  header[8] = 8;
  header[9] = 6; // RGBA.
  return Buffer.concat([signature, chunk("IHDR", header), chunk("IDAT", deflateSync(pixels)), chunk("IEND", Buffer.alloc(0))]);
}

// The Collab logo is made only of circles. Each icon rasterizes them at its own size.
function logo(svg: string) {
  const box = svg.match(/viewBox="0 0 ([\d.]+) ([\d.]+)"/);
  const circles = [...svg.matchAll(/<circle cx="([\d.]+)" cy="([\d.]+)" r="([\d.]+)"\s*\/>/g)];
  if (!box || !circles.length || circles.length !== (svg.match(/<circle\b/g) ?? []).length) throw new Error("Expected the Collab circle logo.");
  const [, width, height] = box.map(Number);
  return { width, height, circles: circles.map(([, x, y, r]) => ({ x: Number(x), y: Number(y), r: Number(r) })) };
}

// The logo alone on a clear square, as Windows icons are. The dots span 97% of the longer side.
export function bareIcon(svg: string, brand: string, size: number) {
  const { circles } = logo(svg);
  const [left, top] = [Math.min(...circles.map(({ x, r }) => x - r)), Math.min(...circles.map(({ y, r }) => y - r))];
  const [right, bottom] = [Math.max(...circles.map(({ x, r }) => x + r)), Math.max(...circles.map(({ y, r }) => y + r))];
  const scale = size * .97 / Math.max(right - left, bottom - top);
  const dots = circles.map(({ x, y, r }) => ({ x: size / 2 + (x - (left + right) / 2) * scale, y: size / 2 + (y - (top + bottom) / 2) * scale, r: r * scale }));
  const ink = rgb(brand);
  const stride = 1 + size * 4;
  const pixels = Buffer.alloc(stride * size);
  for (let row = 0; row < size; row++) {
    for (let col = 0; col < size; col++) {
      const mark = Math.max(...dots.map(dot => coverage(dot.r - Math.hypot(dot.x - col - .5, dot.y - row - .5))));
      pixels.set([...ink, Math.round(255 * mark)], row * stride + 1 + col * 4);
    }
  }
  return png(size, pixels);
}

// An ICO file: a directory, then the PNG of each size.
export function ico(images: { size: number; bytes: Buffer }[]) {
  const directory = Buffer.alloc(6 + 16 * images.length);
  directory.writeUInt16LE(1, 2);
  directory.writeUInt16LE(images.length, 4);
  let offset = directory.length;
  images.forEach(({ size, bytes }, i) => {
    const at = 6 + 16 * i;
    directory[at] = directory[at + 1] = size % 256; // 0 stands for 256.
    directory.writeUInt16LE(1, at + 4);
    directory.writeUInt16LE(32, at + 6);
    directory.writeUInt32LE(bytes.length, at + 8);
    directory.writeUInt32LE(offset, at + 12);
    offset += bytes.length;
  });
  return Buffer.concat([directory, ...images.map(({ bytes }) => bytes)]);
}

// Keep the maskable background opaque and the logo inside the 80% safe circle.
// A tile smaller than the size leaves a clear margin around it, as macOS icons have.
export function installIcon(svg: string, brand: string, dark: string, size: number, maskable: boolean, tile = size) {
  const { width, height, circles } = logo(svg);
  const center = size / 2;
  const scale = tile * .69 / Math.max(width, height);
  const dots = circles.map(({ x, y, r }) => ({ x: (x - width / 2) * scale, y: (y - height / 2) * scale, r: r * scale }));
  if (dots.some(dot => Math.hypot(dot.x, dot.y) + dot.r + 1 > tile * .4)) throw new Error("Collab logo exceeds the maskable safe area.");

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
  return png(size, pixels);
}
