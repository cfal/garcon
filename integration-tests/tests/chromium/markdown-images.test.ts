import { expect, test } from 'bun:test';
import { expect as browserExpect, type Locator, type Page } from 'playwright/test';
import { mkdir, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { withChromiumFixture } from '../../support/chromium-fixture.js';
import { Deferred } from '../../support/deferred.js';

async function createImageBuffer(page: Page, dimensions: { width: number; height: number }): Promise<Buffer> {
  const encoded = await page.evaluate(({ width, height }) => {
    const canvas = document.createElement('canvas');
    canvas.width = width;
    canvas.height = height;
    const context = canvas.getContext('2d')!;
    context.fillStyle = '#238636';
    context.fillRect(0, 0, width, height);
    context.fillStyle = '#ffffff';
    context.fillRect(width / 4, height / 4, width / 2, height / 2);
    return canvas.toDataURL('image/png').split(',')[1];
  }, dimensions);
  return Buffer.from(encoded, 'base64');
}

async function expectDecodedImage(image: Locator): Promise<void> {
  await browserExpect.poll(() => image.evaluate((element) =>
    element instanceof HTMLImageElement && element.complete && element.naturalWidth > 0,
  )).toBe(true);
}

async function expectSizeOptionsToFit(sizeSelect: Locator): Promise<void> {
  const optionWidths = await sizeSelect.evaluate((element) => {
    if (!(element instanceof HTMLSelectElement)) throw new Error('Expected select');
    const styles = getComputedStyle(element);
    const context = document.createElement('canvas').getContext('2d')!;
    context.font = styles.font;
    const availableWidth = element.clientWidth - parseFloat(styles.paddingLeft) - parseFloat(styles.paddingRight);
    return Array.from(element.options, (option) => ({
      text: option.text,
      width: context.measureText(option.text).width,
      availableWidth,
    }));
  });
  for (const option of optionWidths) {
    expect(option.width, option.text).toBeLessThanOrEqual(option.availableWidth);
  }
}

test('Markdown images use authenticated file reads on the owning remote executor', async () => {
  await withChromiumFixture('markdown-remote-images', async ({ page, integration, assertNoBrowserErrors }) => {
    const { client, executionDirs, directAgents, garcon } = integration;
    const path = join(executionDirs.project, 'capture.png');
    await writeFile(path, await createImageBuffer(page, { width: 160, height: 90 }));
    const chatId = integration.newChatId();
    const started = await client.startDirectChat({
      chatId, content: `![Relative capture](capture.png)\n\n![Absolute capture](${path})`,
      projectPath: executionDirs.project, agent: directAgents.openAi,
    });
    await client.waitForTurnTerminal(chatId, started.turnId);
    const fileRequests: Array<{ url: string; authorization?: string }> = [];
    const rawRequests: string[] = [];
    page.on('request', (request) => {
      const url = new URL(request.url());
      if (url.pathname === '/api/v1/files/content') fileRequests.push({ url: request.url(), authorization: request.headers().authorization });
      if (url.pathname.endsWith('/capture.png')) rawRequests.push(request.url());
    });
    await page.goto(`${garcon.baseUrl}/chat/${chatId}`);
    const assistant = page.locator('[data-chat-message-type="assistant-message"]');
    const images = assistant.locator('.markdown-image img');
    await browserExpect(images).toHaveCount(2);
    for (const image of await images.all()) {
      await browserExpect(image).toHaveAttribute('src', /^blob:/);
      await expectDecodedImage(image);
    }
    expect(await images.nth(0).getAttribute('src')).toBe(await images.nth(1).getAttribute('src'));
    expect(fileRequests).toHaveLength(1);
    await assistant.getByRole('img', { name: 'Relative capture', exact: true }).click();
    const expandedImage = page.locator('[data-workspace-surface-id^="file:"] img[alt="capture.png"]');
    await browserExpect(expandedImage).toHaveAttribute('src', /^blob:/);
    await expectDecodedImage(expandedImage);
    expect(fileRequests).toHaveLength(2);
    for (const request of fileRequests) {
      const query = new URL(request.url).searchParams;
      expect(query.get('executorId')).toBe(client.executorId);
      expect(query.get('projectPath')).toBe(executionDirs.project);
      expect(query.get('path')).toBe('capture.png');
      expect(request.authorization).toBe(`Bearer ${garcon.authToken}`);
    }
    expect(rawRequests).toEqual([]);
    assertNoBrowserErrors();
  }, undefined, { executionBackend: 'remote-executor-dials', projectRoots: 'separate' });
}, 60_000);

for (const executionBackend of ['local', 'remote-controller-dials', 'remote-executor-dials'] as const) {
  test(`assistant images distinguish blocked, usable and invalid copies on ${executionBackend}`, async () => {
    await withChromiumFixture(`markdown-artifacts-${executionBackend}`, async ({ page, integration, assertNoBrowserErrors }) => {
      const { client, executionDirs, directAgents, garcon } = integration;
      const project = join(executionDirs.project, 'demo');
      await mkdir(project);
      const png = await createImageBuffer(page, { width: 64, height: 32 });
      const outside = join(executionDirs.root, 'example.png');
      const inside = join(project, 'example.png');
      await writeFile(outside, png);
      await writeFile(inside, png);
      await writeFile(join(project, 'invalid.png'), 'synthetic invalid image');
      const chatId = integration.newChatId();
      const started = await client.startDirectChat({
        chatId, projectPath: project, agent: directAgents.openAi,
        content: [
          `![Blocked](sandbox:${outside})`,
          '![Copy](example.png)',
          `![In project](sandbox:${inside})`,
          '![Invalid](invalid.png)',
        ].join('\n\n'),
      });
      await client.waitForTurnTerminal(chatId, started.turnId);
      const reads: string[] = [];
      page.on('request', request => {
        const { pathname, searchParams } = new URL(request.url());
        if (pathname === '/api/v1/files/content') {
          reads.push([searchParams.get('executorId'), searchParams.get('projectPath'), searchParams.get('path')].join(':'));
        }
      });
      await page.goto(`${garcon.baseUrl}/chat/${chatId}`);
      const assistant = page.locator('[data-chat-message-type="assistant-message"]');
      const blocked = assistant.locator('.markdown-image-error').filter({ hasText: 'Blocked' });
      await browserExpect(blocked).toContainText(`outside the accessible folder ${executionDirs.project}`);
      await browserExpect(blocked).toContainText('Ask the agent to save a copy');
      await browserExpect(blocked.getByRole('button')).toHaveCount(0);
      await expectDecodedImage(assistant.getByRole('img', { name: 'Copy', exact: true }));
      await expectDecodedImage(assistant.getByRole('img', { name: 'In project', exact: true }));
      await browserExpect(assistant.getByRole('button', { name: 'Retry image Invalid' })).toBeVisible();
      expect(reads.sort()).toEqual(['example.png', 'invalid.png'].map(file =>
        `${client.executorId}:${executionDirs.project}:demo/${file}`));
      assertNoBrowserErrors();
    }, undefined, { executionBackend, projectRoots: 'separate' });
  }, 60_000);
}

test('persists inline image size limits and bounds local and external images without distortion', async () => {
  await withChromiumFixture('markdown-image-layout', async ({ page, integration, assertNoBrowserErrors }) => {
    const { client, executionDirs, directAgents } = integration;
    const images = [
      { name: 'Wide capture', file: 'wide.png', width: 3200, height: 400 },
      { name: 'Tall capture', file: 'tall.png', width: 800, height: 2400 },
      { name: 'Small capture', file: 'small.png', width: 160, height: 90 },
    ];
    const buffers: Buffer[] = [];
    for (const dimensions of images) {
      const buffer = await createImageBuffer(page, dimensions);
      buffers.push(buffer);
      await writeFile(join(executionDirs.project, dimensions.file), buffer);
    }
    const externalUrl = 'https://images.example.test/capture.png';
    let externalAuthenticated = false;
    await page.route(externalUrl, async (route) => {
      externalAuthenticated ||= route.request().headers().authorization !== undefined;
      await route.fulfill({ contentType: 'image/png', body: buffers[0] });
    });
    const source = [
      ...images.map(({ name, file }) => `![${name}](${file})`),
      `![External capture](${externalUrl})`,
    ].join('\n\n');
    const chatId = integration.newChatId();
    const started = await client.startDirectChat({
      chatId,
      content: source,
      projectPath: executionDirs.project,
      agent: directAgents.openAi,
    });
    await client.waitForTurnTerminal(chatId, started.turnId);
    const otherChatId = integration.newChatId();
    const otherStarted = await client.startDirectChat({
      chatId: otherChatId,
      content: '![Other capture](small.png)',
      projectPath: executionDirs.project,
      agent: directAgents.openAi,
    });
    await client.waitForTurnTerminal(otherChatId, otherStarted.turnId);
    const releaseSettings = new Deferred<void>();
    let settingsRequested = false;
    await page.route('**/api/v1/app/settings', async (route) => {
      settingsRequested = true;
      await releaseSettings.promise;
      await route.continue();
    });
    await page.goto(`${integration.garcon.baseUrl}/chat/${chatId}`);
    const assistant = page.locator('[data-chat-message-type="assistant-message"]');
    const smallImage = assistant.getByRole('img', { name: 'Small capture', exact: true });
    try {
      await expectDecodedImage(smallImage);
      expect(settingsRequested).toBe(true);
    } finally {
      releaseSettings.resolve();
    }
    const artifactDirectory = new URL('../../artifacts/chromium/', import.meta.url).pathname;
    await mkdir(artifactDirectory, { recursive: true });
    await browserExpect(page.locator('html')).toHaveAttribute('data-inline-image-thumbnail-size', 'medium');
    const thumbnailSizes = [
      { size: 'medium', maxWidth: 640, maxHeight: 320 },
      { size: 'small', maxWidth: 320, maxHeight: 180 },
      { size: 'large', maxWidth: 960, maxHeight: 480 },
      { size: 'full', maxWidth: Infinity, maxHeight: Infinity },
    ];
    const viewports = [
      { label: 'desktop', width: 1440, height: 900 },
      { label: 'mobile', width: 390, height: 844 },
    ];
    const renderedImages = [...images, { name: 'External capture', width: 3200, height: 400 }];
    for (const { size, maxWidth, maxHeight } of thumbnailSizes) {
      await page.setViewportSize({ width: 1440, height: 900 });
      await browserExpect(page.locator('.mobile-shell')).toHaveCount(0);
      if (size !== 'medium') {
        await assistant.locator('.markdown-image').nth(2).scrollIntoViewIfNeeded();
        await browserExpect(smallImage).toHaveAttribute('src', /^blob:/);
        await page.getByRole('button', { name: 'More actions', exact: true }).click();
        await page.getByRole('menuitem', { name: 'Settings', exact: true }).click();
        const dialog = page.getByRole('dialog', { name: 'Settings', exact: true });
        const sizeSelect = dialog.getByRole('combobox', { name: 'Inline image thumbnail size (px)' });
        const originalImage = await smallImage.elementHandle();
        const originalSource = await smallImage.getAttribute('src');
        await sizeSelect.selectOption(size);
        await browserExpect(page.locator('html')).toHaveAttribute('data-inline-image-thumbnail-size', size);
        await browserExpect(smallImage).toHaveAttribute('src', originalSource!);
        expect(await smallImage.evaluate((element, original) => element === original, originalImage)).toBe(true);
        await originalImage?.dispose();
        for (const width of [390, 320]) {
          await page.setViewportSize({ width, height: 844 });
          await browserExpect(page.locator('.mobile-shell')).toHaveCount(1);
          await sizeSelect.scrollIntoViewIfNeeded();
          expect(await dialog.getByRole('tabpanel').evaluate((element) =>
            element.scrollWidth <= element.clientWidth + 1,
          )).toBe(true);
          await expectSizeOptionsToFit(sizeSelect);
          if (size === 'small') {
            await page.screenshot({ path: join(artifactDirectory, `markdown-image-settings-${width}.png`) });
          }
        }
        await page.setViewportSize({ width: 1440, height: 900 });
        await browserExpect(page.locator('.mobile-shell')).toHaveCount(0);
        await dialog.getByRole('button', { name: 'Close', exact: true }).click();
      }
      for (const { label, width, height } of viewports) {
        await page.setViewportSize({ width, height });
        await browserExpect(page.locator('.mobile-shell')).toHaveCount(label === 'mobile' ? 1 : 0);
        for (const [index, { name, width: naturalWidth, height: naturalHeight }] of renderedImages.entries()) {
          const image = assistant.getByRole('img', { name, exact: true });
          await assistant.locator('.markdown-image').nth(index).scrollIntoViewIfNeeded();
          await expectDecodedImage(image);
          const metrics = await image.evaluate((element) => {
            if (!(element instanceof HTMLImageElement)) throw new Error('Expected image');
            const bounds = element.getBoundingClientRect();
            const markdown = element.closest('.markdown-body')!.getBoundingClientRect();
            return {
              width: bounds.width,
              height: bounds.height,
              left: bounds.left,
              right: bounds.right,
              parentLeft: markdown.left,
              parentRight: markdown.right,
            };
          });
          const expectedWidth = Math.min(
            naturalWidth,
            maxWidth,
            metrics.parentRight - metrics.parentLeft,
            maxHeight * naturalWidth / naturalHeight,
          );
          expect(Math.abs(metrics.width - expectedWidth)).toBeLessThan(1);
          expect(metrics.width).toBeLessThanOrEqual(maxWidth);
          expect(metrics.height).toBeLessThanOrEqual(maxHeight);
          expect(metrics.left).toBeGreaterThanOrEqual(metrics.parentLeft - 1);
          expect(metrics.right).toBeLessThanOrEqual(metrics.parentRight + 1);
          expect(Math.abs(metrics.width / metrics.height - naturalWidth / naturalHeight)).toBeLessThan(0.02);
          if (name === 'Small capture') expect(metrics.width).toBeLessThanOrEqual(160);
        }
        await page.screenshot({ path: join(artifactDirectory, `markdown-images-${size}-${label}.png`) });
      }
    }
    const pixel = await smallImage.evaluate((element) => {
      if (!(element instanceof HTMLImageElement)) throw new Error('Expected image');
      const canvas = document.createElement('canvas');
      canvas.width = canvas.height = 1;
      const context = canvas.getContext('2d')!;
      context.drawImage(element, 0, 0);
      return [...context.getImageData(0, 0, 1, 1).data];
    });
    expect(pixel).toEqual([35, 134, 54, 255]);
    expect(externalAuthenticated).toBe(false);

    await page.setViewportSize({ width: 1440, height: 900 });
    await page.reload();
    await browserExpect(page.locator('html')).toHaveAttribute('data-inline-image-thumbnail-size', 'full');
    const savedSize = await page.evaluate(() =>
      JSON.parse(localStorage.getItem('pref_local_settings') ?? '{}').inlineImageThumbnailSize,
    );
    expect(savedSize).toBe('full');
    await browserExpect(assistant.getByRole('img', { name: 'Tall capture', exact: true })).toHaveCSS('max-height', 'none');
    const composer = page.locator('[data-conversation-composer-host] textarea[placeholder="Reply..."]');
    await composer.focus();
    const originalComposer = await composer.elementHandle();
    const composerBounds = await composer.boundingBox();
    for (const target of [otherChatId, chatId, otherChatId, chatId]) {
      await page.locator(`[data-sidebar-virtual-row="${target}"] [data-slot="sidebar-chat-summary"]`)
        .evaluate((element) => element.closest('button')!.click());
      await page.locator(`[data-conversation-panel-chat-id="${target}"]`).waitFor({ state: 'visible' });
    }
    expect(await composer.evaluate((element, original) => element === original, originalComposer)).toBe(true);
    expect(await composer.evaluate((element) => document.activeElement === element)).toBe(true);
    expect(Math.abs((await composer.boundingBox())!.y - composerBounds!.y)).toBeLessThan(1);
    await assistant.getByRole('button', { name: 'Open image Small capture', exact: true }).click();
    await expectDecodedImage(page.getByRole('img', { name: 'small.png', exact: true }));
    assertNoBrowserErrors();
  });
}, 180_000);

test('opens remote thumbnails in the image viewer with mouse, keyboard, and mobile controls', async () => {
  await withChromiumFixture('markdown-image-viewer', async ({ page, integration, assertNoBrowserErrors }) => {
    const { client, executionDirs, directAgents, garcon } = integration;
    await writeFile(join(executionDirs.project, 'capture.png'), await createImageBuffer(page, { width: 1400, height: 900 }));
    await writeFile(join(executionDirs.project, 'linked.md'), '# Linked document');
    const chatId = integration.newChatId();
    const started = await client.startDirectChat({
      chatId,
      content: '![Capture](capture.png)\n\n[![Linked capture](capture.png)](linked.md)',
      projectPath: executionDirs.project,
      agent: directAgents.openAi,
    });
    await client.waitForTurnTerminal(chatId, started.turnId);
    await page.addInitScript(() => {
      const settings = JSON.parse(localStorage.getItem('pref_local_settings') ?? '{}');
      localStorage.setItem('pref_local_settings', JSON.stringify({ ...settings, imageViewerOpenPlacement: 'dialog' }));
    });
    const contentRequests: Array<{ url: string; authorization?: string }> = [];
    const releaseContent = new Deferred<void>();
    await page.route('**/api/v1/files/content?**', async (route) => {
      contentRequests.push({ url: route.request().url(), authorization: route.request().headers().authorization });
      await releaseContent.promise;
      await route.continue();
    });
    await page.goto(`${garcon.baseUrl}/chat/${chatId}`);
    const assistant = page.locator('[data-chat-message-type="assistant-message"]');
    const thumbnail = assistant.getByRole('button', { name: 'Open image Capture', exact: true });
    const thumbnailImage = thumbnail.getByRole('img');
    const imageLink = assistant.getByRole('link', { name: 'Linked capture', exact: true });
    const dialog = page.locator('[role="dialog"][data-workspace-surface-id^="file:"]');
    const expandedImage = dialog.getByRole('img', { name: 'capture.png', exact: true });
    try {
      const spinner = assistant.getByRole('status', { name: 'Loading image...' }).first();
      await browserExpect(spinner.locator('svg.animate-spin')).toBeVisible();
      await browserExpect(spinner).toHaveText('');
      await browserExpect(spinner).toHaveAttribute('aria-busy', 'true');
      await browserExpect(thumbnail).toHaveCount(0);
    } finally {
      releaseContent.resolve();
    }
    await expectDecodedImage(thumbnailImage);
    const thumbnailSource = await thumbnailImage.getAttribute('src');
    await browserExpect(imageLink.locator('button')).toHaveCount(0);
    const artifactDirectory = new URL('../../artifacts/chromium/', import.meta.url).pathname;
    await mkdir(artifactDirectory, { recursive: true });
    for (const activation of ['click', 'Enter', 'Space']) {
      if (activation === 'click') {
        await thumbnailImage.click();
      } else {
        await thumbnail.press(activation);
      }
      await expectDecodedImage(expandedImage);
      expect(await expandedImage.getAttribute('src')).not.toBe(thumbnailSource);
      await browserExpect(dialog.getByRole('button', { name: 'Fit to window (0)', exact: true })).toBeVisible();
      await browserExpect(expandedImage).toBeVisible();
      const beforeZoom = await expandedImage.boundingBox();
      await dialog.getByRole('button', { name: 'Zoom in (+)', exact: true }).click();
      await browserExpect.poll(async () => (await expandedImage.boundingBox())!.width).toBeGreaterThan(beforeZoom!.width);
      if (activation === 'click') {
        await page.screenshot({ path: join(artifactDirectory, 'markdown-image-viewer-desktop.png') });
        await dialog.getByRole('button', { name: 'Fit to window (0)', exact: true }).click();
        const viewport = dialog.locator('[data-workspace-scroll-region="primary"]');
        await viewport.evaluate(element => {
          Object.assign(element.style, { flex: 'none', width: '600.75px', height: '406.75px', zoom: '0.8' });
        });
        await browserExpect.poll(() => viewport.evaluate(async element => {
          for (let frame = 0; frame < 4; frame++) {
            await new Promise(requestAnimationFrame);
            if (element.scrollWidth > element.clientWidth || element.scrollHeight > element.clientHeight) return false;
          }
          return true;
        })).toBe(true);
        await browserExpect(expandedImage).toBeVisible();
      }
      await page.keyboard.press('Escape');
      await browserExpect(dialog).toHaveCount(0);
      await browserExpect(thumbnail).toBeFocused();
      await expectDecodedImage(thumbnailImage);
    }
    expect(contentRequests.length).toBeGreaterThanOrEqual(3);
    for (const request of contentRequests) {
      const query = new URL(request.url).searchParams;
      expect(query.get('executorId')).toBe(client.executorId);
      expect(query.get('projectPath')).toBe(executionDirs.project);
      expect(query.get('path')).toBe('capture.png');
      expect(request.authorization).toBe(`Bearer ${garcon.authToken}`);
    }
    await imageLink.click();
    await browserExpect(page.getByRole('heading', { name: 'Linked document', exact: true })).toBeVisible();

    await page.setViewportSize({ width: 390, height: 844 });
    await page.goto(`${garcon.baseUrl}/chat/${chatId}`);
    await browserExpect(page.locator('.mobile-shell')).toHaveCount(1);
    await thumbnail.click();
    const mobileImage = page.getByRole('img', { name: 'capture.png', exact: true });
    await expectDecodedImage(mobileImage);
    await browserExpect(mobileImage).toBeVisible();
    await browserExpect(page.getByRole('button', { name: 'Fit to window (0)', exact: true })).toBeVisible();
    await page.screenshot({ path: join(artifactDirectory, 'markdown-image-viewer-mobile.png') });
    assertNoBrowserErrors();
  }, undefined, { classicScrollbars: true, executionBackend: 'remote-controller-dials', projectRoots: 'separate' });
}, 180_000);
