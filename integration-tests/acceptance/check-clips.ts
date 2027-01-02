import assert from 'node:assert/strict';
import { mkdir, mkdtemp, readFile, rm } from 'node:fs/promises';
import { join } from 'node:path';
import { chromium } from 'playwright';
import { recordChromiumActions, withChromiumFixture } from '../support/chromium-fixture.js';
import { validateClip } from './clip.js';

const root = join(import.meta.dir, '../artifacts');
await mkdir(root, { recursive: true });
const directory = await mkdtemp(join(root, 'clip-check-'));
const browser = await chromium.launch();
try {
  const size = { width: 641, height: 361 };
  const page = await browser.newPage({ viewport: size });
  const path = join(directory, 'sample.webm');
  const check = () => validateClip(browser, path, size, 2500);
  await assert.rejects(check, /ENOENT/);
  await Bun.write(path, '');
  await assert.rejects(check, /incomplete/);
  const record = async (duration: number) => {
    await page.screencast.start({ path, size });
    await Bun.sleep(duration);
    await page.screencast.stop();
  };
  await record(2500);
  await assert.rejects(check, /Blank recorded frame/);
  await page.setContent('<p style="position:fixed;top:0;right:0;margin:4px">Click Send</p><i style="position:fixed;top:50%;left:50%;width:9px;height:9px;background:black"></i>');
  await record(2500);
  await assert.rejects(check, /Blank recorded frame/);
  const content = '<h1 style="background:#147d75;color:white">Release checklist</h1><p>Confirm the new settings.</p>';
  await page.setContent(content);
  const recordBlankFor = async (before: number, during: number, after: number) => {
    await page.screencast.start({ path, size });
    await Bun.sleep(before);
    await page.setContent('');
    await Bun.sleep(during);
    if (after) await page.setContent(content);
    await Bun.sleep(after);
    await page.screencast.stop();
  };
  await recordBlankFor(2500, 900, 1200);
  await validateClip(browser, path, size, 4600);
  await assert.rejects(validateClip(browser, path, size, 1200), /duration/);
  await recordBlankFor(2000, 500, 0);
  await assert.rejects(check, /Blank recorded frame/);
  await page.setContent(content);
  await record(40);
  await assert.rejects(validateClip(browser, path, size, 4000), /duration/);
  await record(2500);
  await check();
  await assert.rejects(validateClip(browser, path, { ...size, width: 700 }, 2500), /dimensions/);
  await assert.rejects(validateClip(browser, path, size, 9000), /duration/);
  const complete = await readFile(path);
  const betweenSamples = Buffer.from(complete);
  const frameAt480ms = betweenSamples.indexOf(Buffer.from([0x81, 0x01, 0xe0, 0x00]));
  assert.ok(frameAt480ms > 0);
  betweenSamples.fill(0xff, frameAt480ms + 4, frameAt480ms + 12);
  await Bun.write(path, betweenSamples);
  await assert.rejects(check, /Recorded video decode error/);
  await Bun.write(path, complete.subarray(0, -1));
  await assert.rejects(check, /incomplete/);
  for (const start of [0.25, 0.5]) {
    const damaged = Buffer.from(complete);
    damaged.fill(0, Math.floor(start * complete.length), Math.floor((start + 0.5) * complete.length));
    await Bun.write(path, damaged);
    await assert.rejects(check);
  }
  let validated = false;
  await assert.rejects(withChromiumFixture('damaged-clip', async fixture => {
    const cast = fixture.page.screencast;
    const stop = cast.stop.bind(cast);
    cast.stop = async () => {
      await stop();
      await Bun.write(path, (await readFile(path)).subarray(0, -1));
    };
    await recordChromiumActions(fixture, {
      title: 'Recording check', expectation: 'Reject a truncated clip.', path,
      validated: () => { validated = true; },
    }, () => fixture.page.setContent(content));
  }, undefined, {}, browser), /incomplete Playwright WebM segment/);
  assert.equal(validated, false);
  assert.equal(await Bun.file(path).exists(), false);
  if (process.argv.includes('--still')) {
    await page.setViewportSize({ width: 1440, height: 900 });
    const size = page.viewportSize()!;
    await page.screencast.start({ path, size });
    await Bun.sleep(60_000);
    await page.screencast.stop();
    await validateClip(browser, path, size, 60_000);
  }
} finally {
  await browser.close();
  await rm(directory, { recursive: true, force: true });
}
