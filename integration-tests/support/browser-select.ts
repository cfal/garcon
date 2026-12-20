import { inflateSync } from 'node:zlib';
import type { Locator } from 'playwright';

export type Rgb = readonly [number, number, number];

export const SELECT_CONTROL = { left: 40, top: 40, width: 200, height: 36 } as const;
export const SELECT_CONTROL_COLOR: Rgb = [250, 200, 0];
export const SELECT_BETA_COLOR: Rgb = [0, 200, 0];
export const SELECT_PAGE_COLOR: Rgb = [24, 32, 96];
export const SELECT_COMMITTED_COLOR: Rgb = [160, 32, 160];

const css = (color: Rgb) => `rgb(${color.join(', ')})`;

export const SELECT_FIXTURE = `<!doctype html><html><head><title>Select loading</title><style>
html, body { margin: 0; height: 100%; background: ${css(SELECT_PAGE_COLOR)}; }
body.committed { background: ${css(SELECT_COMMITTED_COLOR)}; }
select {
  position: fixed; left: ${SELECT_CONTROL.left}px; top: ${SELECT_CONTROL.top}px;
  width: ${SELECT_CONTROL.width}px; height: ${SELECT_CONTROL.height}px;
  font: 16px sans-serif; color: rgb(0, 0, 0); background: ${css(SELECT_CONTROL_COLOR)};
}
option[value="beta"] { background: ${css(SELECT_BETA_COLOR)}; color: rgb(0, 0, 0); }
</style></head><body>
<select aria-label="Choice"><option value="alpha">Alpha</option><option value="beta">Beta</option></select>
<script>
const select = document.querySelector('select');
const beta = select.options[1];
const seen = { input: 0, change: 0, trusted: true };
for (const type of ['input', 'change']) {
  select.addEventListener(type, (event) => {
    seen[type] += 1;
    seen.trusted = seen.trusted && event.isTrusted;
  });
}
select.addEventListener('change', () => document.body.classList.toggle('committed', select.value === 'beta'));
let reported = '';
const report = () => {
  let status = 'Select closed ' + select.value + ' ' + seen.input + ' ' + seen.change + ' ' + seen.trusted;
  if (select.matches(':open')) {
    const box = beta.getBoundingClientRect();
    const x = Math.round(box.x + box.width / 2);
    const y = Math.round(box.y + box.height / 2);
    const hit = box.width > 0 && box.height > 0 && document.elementFromPoint(x, y) === beta;
    status = hit ? 'Select open ' + x + ' ' + y : 'Select open hidden';
  }
  if (status !== reported) document.title = reported = status;
};
report();
setInterval(report, 50);
</script></body></html>`;

export const SELECT_CLOSED_ALPHA = 'Select closed alpha 0 0 true';
export const SELECT_COMMITTED_BETA = 'Select closed beta 1 1 true';

export function serveSelectFixture() {
  return Bun.serve({
    hostname: '127.0.0.1',
    port: 0,
    fetch: () => new Response(SELECT_FIXTURE, { headers: { 'content-type': 'text/html' } }),
  });
}

export function openBetaCenter(title: string): { x: number; y: number } | null {
  const match = /^Select open (\d+) (\d+)$/.exec(title);
  return match ? { x: Number(match[1]), y: Number(match[2]) } : null;
}

export interface PixelImage {
  readonly width: number;
  readonly height: number;
  readonly channels: number;
  readonly data: Uint8Array;
}

export interface ImageRegion {
  readonly left: number;
  readonly top: number;
  readonly right: number;
  readonly bottom: number;
  readonly imageWidth: number;
  readonly imageHeight: number;
}

export interface ImageRegionQuery {
  readonly color: Rgb;
  readonly tolerance: number;
  readonly minimumSize: number;
  readonly below: number;
}

function paeth(left: number, up: number, upLeft: number): number {
  const estimate = left + up - upLeft;
  const toLeft = Math.abs(estimate - left);
  const toUp = Math.abs(estimate - up);
  const toUpLeft = Math.abs(estimate - upLeft);
  if (toLeft <= toUp && toLeft <= toUpLeft) return left;
  return toUp <= toUpLeft ? up : upLeft;
}

export function decodePng(bytes: Uint8Array): PixelImage {
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  const compressed: Uint8Array[] = [];
  let width = 0;
  let height = 0;
  let channels = 0;
  for (let offset = 8; offset < bytes.length;) {
    const length = view.getUint32(offset);
    const type = new TextDecoder().decode(bytes.subarray(offset + 4, offset + 8));
    const body = bytes.subarray(offset + 8, offset + 8 + length);
    if (type === 'IHDR') {
      width = view.getUint32(offset + 8);
      height = view.getUint32(offset + 12);
      const [depth, color, , , interlace] = body.subarray(8, 13);
      if (depth !== 8 || interlace !== 0 || (color !== 2 && color !== 6)) {
        throw new Error(`Unsupported PNG layout: depth ${depth}, color ${color}, interlace ${interlace}`);
      }
      channels = color === 6 ? 4 : 3;
    } else if (type === 'IDAT') {
      compressed.push(body);
    } else if (type === 'IEND') {
      break;
    }
    offset += 12 + length;
  }
  const packed = inflateSync(Buffer.concat(compressed));
  const stride = width * channels;
  const data = new Uint8Array(height * stride);
  for (let y = 0; y < height; y++) {
    const filter = packed[y * (stride + 1)];
    const source = y * (stride + 1) + 1;
    const row = y * stride;
    for (let x = 0; x < stride; x++) {
      const left = x >= channels ? data[row + x - channels]! : 0;
      const up = y > 0 ? data[row - stride + x]! : 0;
      const upLeft = y > 0 && x >= channels ? data[row - stride + x - channels]! : 0;
      const predictor = filter === 0 ? 0
        : filter === 1 ? left
        : filter === 2 ? up
        : filter === 3 ? (left + up) >> 1
        : filter === 4 ? paeth(left, up, upLeft)
        : Number.NaN;
      if (Number.isNaN(predictor)) throw new Error(`Unsupported PNG filter ${filter}`);
      data[row + x] = (packed[source + x]! + predictor) & 0xff;
    }
  }
  return { width, height, channels, data };
}

export async function decodeJpeg(bytes: Uint8Array): Promise<PixelImage> {
  return decodePng(await new Bun.Image(bytes).png({ compressionLevel: 0 }).bytes());
}

export function findImageRegion(image: PixelImage, query: ImageRegionQuery): ImageRegion | null {
  const { width, height, channels, data } = image;
  const matches = (offset: number) =>
    Math.abs(data[offset]! - query.color[0]) <= query.tolerance
    && Math.abs(data[offset + 1]! - query.color[1]) <= query.tolerance
    && Math.abs(data[offset + 2]! - query.color[2]) <= query.tolerance;
  let top = -1;
  let bottom = -1;
  let left = width;
  let right = -1;
  for (let y = Math.max(0, Math.ceil(query.below)); y < height; y++) {
    let run = 0;
    let longest = 0;
    let start = 0;
    for (let x = 0; x < width; x++) {
      run = matches((y * width + x) * channels) ? run + 1 : 0;
      if (run > longest) {
        longest = run;
        start = x - run + 1;
      }
    }
    if (longest >= query.minimumSize) {
      if (top < 0) top = y;
      bottom = y;
      left = Math.min(left, start);
      right = Math.max(right, start + longest - 1);
    } else if (top >= 0) {
      break;
    }
  }
  if (top < 0 || bottom - top + 1 < query.minimumSize) return null;
  return { left, top, right, bottom, imageWidth: width, imageHeight: height };
}

export function selectRegions(image: PixelImage): { control: ImageRegion | null; beta: ImageRegion | null } {
  const control = findImageRegion(image, { color: SELECT_CONTROL_COLOR, tolerance: 40, minimumSize: 12, below: 0 });
  const beta = control
    ? findImageRegion(image, { color: SELECT_BETA_COLOR, tolerance: 60, minimumSize: 12, below: control.bottom + 1 })
    : null;
  return { control, beta };
}

export function pixelAt(image: PixelImage, x: number, y: number): Rgb {
  const offset = (y * image.width + x) * image.channels;
  return [image.data[offset]!, image.data[offset + 1]!, image.data[offset + 2]!];
}

export function regionCenterInElement(
  region: ImageRegion,
  element: { readonly x: number; readonly y: number; readonly width: number; readonly height: number },
): { x: number; y: number } {
  const scale = Math.min(element.width / region.imageWidth, element.height / region.imageHeight);
  const left = element.x + (element.width - region.imageWidth * scale) / 2;
  const top = element.y + (element.height - region.imageHeight * scale) / 2;
  return {
    x: left + ((region.left + region.right + 1) / 2) * scale,
    y: top + ((region.top + region.bottom + 1) / 2) * scale,
  };
}

export function nearColor(actual: Rgb, expected: Rgb, tolerance: number): boolean {
  return actual.every((channel, index) => Math.abs(channel - expected[index]!) <= tolerance);
}

export async function canvasImage(canvas: Locator): Promise<PixelImage | null> {
  const url = await canvas.evaluate((node: HTMLCanvasElement) =>
    node.width > 0 && node.height > 0 ? node.toDataURL('image/png') : null);
  return url ? decodePng(Buffer.from(url.slice(url.indexOf(',') + 1), 'base64')) : null;
}

export async function waitForCanvas<T>(
  canvas: Locator,
  read: (image: PixelImage) => T | null,
  description: string,
  timeoutMs = 15_000,
): Promise<T> {
  const deadline = performance.now() + timeoutMs;
  while (performance.now() < deadline) {
    const image = await canvasImage(canvas);
    const value = image ? read(image) : null;
    if (value !== null) return value;
    await Bun.sleep(100);
  }
  throw new Error(`The preview canvas did not show ${description} within ${timeoutMs} ms`);
}
