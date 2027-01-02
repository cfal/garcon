import { readFile, rename } from 'node:fs/promises';
import { join } from 'node:path';
import type { Browser, Page } from 'playwright';

const directory = process.env.GARCON_ACCEPTANCE_DIRECTORY;
const leastVisibleShare = 0.02;

export const recording = Boolean(directory);

export async function reviewPause(milliseconds: number): Promise<void> {
  if (recording) await Bun.sleep(milliseconds);
}

export async function reviewChapter(page: Page, title: string, description: string): Promise<void> {
  if (recording) await page.screencast.showChapter(title, { description });
}

export async function highlightActions(page: Page): Promise<void> {
  if (!recording) return;
  await page.screencast.showActions({
    cursor: 'pointer',
    duration: 950,
    style: {
      highlight: 'outline: 2px solid #147d75',
      title: 'font-size: 18px; max-width: 90vw; white-space: normal; overflow-wrap: anywhere',
    },
  });
}

export async function recordClip(
  page: Page,
  { id, title, expectation }: { id: string; title: string; expectation: string },
  actions: () => Promise<void>,
): Promise<void> {
  const clip = join(directory!, id + '.webm');
  const draft = join(directory!, id + '.draft.webm');
  const started = performance.now();
  const finish = async () => {
    const elapsed = performance.now() - started;
    await page.screencast.stop();
    await validateClip(page.context().browser()!, draft, elapsed);
    await rename(draft, clip);
  };
  await page.screencast.start({ path: draft, size: page.viewportSize()! });
  try {
    await highlightActions(page);
    await page.screencast.showChapter(title, { description: expectation, duration: 3500 });
    await actions();
    await Bun.sleep(3000);
  } catch (error) {
    await finish().catch(console.error);
    throw error;
  }
  await finish();
}

export async function validateClip(browser: Browser, path: string, elapsedMs: number): Promise<void> {
  const bytes = await readFile(path);
  const segmentSize = bytes.indexOf(Buffer.from('18538067', 'hex')) + 4;
  if (bytes.readBigUInt64BE(segmentSize) !== (1n << 56n) + BigInt(bytes.length - segmentSize - 8)) throw new Error('Clip is incomplete');
  const source = 'data:video/webm;base64,' + bytes.toString('base64');
  const probe = await browser.newPage();
  try {
    await probe.evaluate(async ({ source, shortestSeconds, leastVisibleShare }) => {
      const video = document.createElement('video');
      const until = (event: string, act: () => void) => new Promise<void>((resolve, reject) => {
        video.addEventListener(event, () => resolve(), { once: true });
        video.onerror = () => reject(new Error('Unreadable clip'));
        act();
      });
      await until('loadeddata', () => { video.src = source; });
      const { duration } = video;
      if (!Number.isFinite(duration) || duration < shortestSeconds) throw new Error(`Clip of ${duration} s is too short`);
      const canvas = document.createElement('canvas');
      canvas.width = 160;
      canvas.height = 90;
      const context = canvas.getContext('2d', { willReadFrequently: true })!;
      const blank: number[] = [];
      for (const fraction of [0.1, 0.3, 0.5, 0.7, 0.9, 1]) {
        await until('seeked', () => { video.currentTime = Math.min(duration * fraction, duration - 0.04); });
        context.drawImage(video, 0, 0, canvas.width, canvas.height);
        const { data } = context.getImageData(2, 2, canvas.width - 4, canvas.height - 4);
        let visible = 0;
        for (let pixel = 0; pixel < data.length; pixel += 4) {
          if ([0, 1, 2].some(channel => Math.abs(data[pixel + channel] - data[channel]) > 8)) visible++;
        }
        if (visible < data.length / 4 * leastVisibleShare) blank.push(fraction);
      }
      if (blank.length > 1 || blank.includes(1)) throw new Error(`Blank clip frames at ${blank.join(', ')}`);
    }, { source, shortestSeconds: (elapsedMs - Math.max(1500, elapsedMs * 0.15)) / 1000, leastVisibleShare });
  } finally {
    await probe.close();
  }
}
