import { expect, test } from 'bun:test';
import { mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { validateClip } from '../../acceptance/clip.js';
import { closeChromiumBrowser, launchChromiumBrowser } from '../../support/chromium-fixture.js';
import { throwingRejectionOf } from '../../support/promise-assertions.js';

const visible = '<h1 style="background:#147d75;color:white">Release checklist</h1><p>Confirm the new settings.</p>';
const onlyActionMarks = '<p style="position:fixed;top:0;right:0;margin:4px">Click Send</p>'
  + '<i style="position:fixed;top:50%;left:50%;width:9px;height:9px;background:black"></i>';

test('a clip must be complete and show the app', async () => {
  const directory = await mkdtemp(join(tmpdir(), 'acceptance-clip-'));
  const path = join(directory, 'clip.webm');
  const browser = await launchChromiumBrowser();
  try {
    const page = await browser.newPage({ viewport: { width: 640, height: 360 } });
    const record = async (...scenes: [content: string, milliseconds: number][]) => {
      await page.setContent(scenes[0]![0]);
      await page.screencast.start({ path, size: page.viewportSize()! });
      for (const [content, milliseconds] of scenes) {
        await page.setContent(content);
        await Bun.sleep(milliseconds);
      }
      await page.screencast.stop();
      return scenes.reduce((total, [, milliseconds]) => total + milliseconds, 0);
    };
    await validateClip(browser, path, await record([visible, 2500], ['', 900], [visible, 1200]));
    expect(await throwingRejectionOf(validateClip(browser, path, 9000))).toThrow('too short');
    await writeFile(path, (await readFile(path)).subarray(0, -1));
    expect(await throwingRejectionOf(validateClip(browser, path, 2500))).toThrow('incomplete');
    expect(await throwingRejectionOf(validateClip(browser, path, await record([onlyActionMarks, 2500])))).toThrow('Blank clip frames');
    expect(await throwingRejectionOf(validateClip(browser, path, await record([visible, 2000], ['', 500])))).toThrow('Blank clip frames');
  } finally {
    await closeChromiumBrowser(browser);
    await rm(directory, { recursive: true, force: true });
  }
});
