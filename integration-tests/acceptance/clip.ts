import { readFile } from 'node:fs/promises';
import type { Browser } from 'playwright';
import { withTimeout } from '../support/deferred.js';
import type { AcceptanceViewport } from './catalog.js';
import { checkWebmLength } from './webm.js';

const LEAST_VISIBLE_SHARE = 0.02;

export function validateClip(browser: Browser, path: string, size: AcceptanceViewport, elapsedMs: number): Promise<void> {
  const playbackMs = Math.min(16_000, elapsedMs * 2 / 16);
  const decodeTimeout = Math.max(10_000, playbackMs + 6000);
  return withTimeout(decodeClip(browser, path, size, elapsedMs, decodeTimeout), decodeTimeout + 5000, () => 'Timed out validating recorded video');
}

async function decodeClip(browser: Browser, path: string, size: AcceptanceViewport, elapsedMs: number, decodeTimeout: number): Promise<void> {
  const bytes = await readFile(path);
  checkWebmLength(bytes);
  const probe = await browser.newPage();
  try {
    await withTimeout(probe.evaluate(async ({ source, size, elapsedMs, leastVisibleShare }) => {
      const video = document.createElement('video');
      video.muted = true;
      video.src = source;
      video.playbackRate = 16;
      await new Promise<void>((resolve, reject) => {
        video.onended = () => resolve();
        video.onerror = () => reject(new Error('Recorded video decode error'));
        video.play().catch(reject);
      });
      if (video.error || !video.ended) throw new Error('Recorded video decode error');
      const duration = video.duration;
      const shortestMs = elapsedMs - Math.max(1500, elapsedMs * 0.15);
      const longestWithFinalFrameHeldTwiceMs = elapsedMs * 2 + 1500;
      if (!Number.isFinite(duration) || duration <= 0.08
        || duration * 1000 < shortestMs || duration * 1000 > longestWithFinalFrameHeldTwiceMs
        || video.videoWidth !== 2 * Math.floor(size.width / 2)
        || video.videoHeight !== 2 * Math.floor(size.height / 2)) {
        throw new Error('Invalid video duration or dimensions');
      }
      const canvas = document.createElement('canvas');
      canvas.width = 160;
      canvas.height = 90;
      const context = canvas.getContext('2d', { willReadFrequently: true })!;
      const blank: number[] = [];
      for (const fraction of [0.1, 0.3, 0.5, 0.7, 0.9, 1]) {
        await new Promise<void>((resolve, reject) => {
          video.onseeked = () => resolve();
          video.onerror = () => reject(new Error('Recorded video decode error'));
          video.currentTime = Math.min(duration * fraction, duration - 0.04);
        });
        if (video.error || video.readyState < video.HAVE_CURRENT_DATA) throw new Error('Recorded video decode error');
        context.drawImage(video, 0, 0, canvas.width, canvas.height);
        const { data } = context.getImageData(2, 2, canvas.width - 4, canvas.height - 4);
        let visiblePixels = 0;
        for (let pixel = 0; pixel < data.length; pixel += 4) {
          if ([0, 1, 2].some(channel => Math.abs(data[pixel + channel] - data[channel]) > 8)) visiblePixels++;
        }
        if (visiblePixels < data.length / 4 * leastVisibleShare) blank.push(fraction);
      }
      if (blank.length > 1 || blank.includes(1)) throw new Error(`Blank recorded frames at ${blank.join(', ')}`);
    }, { source: 'data:video/webm;base64,' + bytes.toString('base64'), size, elapsedMs, leastVisibleShare: LEAST_VISIBLE_SHARE }),
    decodeTimeout, () => 'Timed out decoding recorded video');
  } finally {
    await probe.close();
  }
}
