import { test } from 'bun:test';
import { join } from 'node:path';
import type { Locator } from 'playwright';
import { expect } from 'playwright/test';
import { type ChromiumFixture, withChromiumFixture } from '../../support/chromium-fixture.js';
import { Deferred, withTimeout } from '../../support/deferred.js';
import { claudeText, claudeToolUse, type FakeClaudeModel } from '../../support/fake-claude-model.js';
import { initializeFixtureRepository } from '../../support/git-fixture.js';
import { liveClaudeRunRequest, liveClaudeStartRequest } from '../../support/live-claude.js';
import { startScriptedClaudeTestEnvironment } from '../../support/scripted-claude.js';

function paragraphs(label: string, count: number) {
  return Array.from({ length: count }, (_, i) => `${label} paragraph ${i + 1}.`).join('\n\n');
}

async function observeReadingPosition(feed: Locator, pinned: boolean, trayTop: number) {
  const paragraph = feed.getByText('History paragraph 36.', { exact: true });
  if (!pinned) {
    await expect.poll(() => feed.evaluate(async el => {
      const start = el.scrollTop;
      for (let i = 0; i < 4; i++) {
        await new Promise(requestAnimationFrame);
        if (el.scrollTop !== start) return false;
      }
      return true;
    })).toBe(true);
    await expect(paragraph).toBeInViewport();
  }
  const marker = pinned ? null : await paragraph.elementHandle();
  const monitor = await feed.evaluateHandle((viewport, { marker, trayTop }) => {
    const panel = viewport.closest('[data-conversation-panel]');
    const tray = panel?.querySelector('[data-composer-status-bar]');
    if (!panel || !tray) throw new Error('Missing conversation tray');
    const expectedPin = String(marker === null);
    const originalTop = marker?.getBoundingClientRect().top ?? 0;

    let previousQueueHeight = 0;
    let failure: string | null = null;
    const sample = () => {
      const queue = panel.querySelector('[data-queue-status-summary]')?.getBoundingClientRect();
      const queueHeight = queue?.height ?? 0;
      const delta = queueHeight - previousQueueHeight;
      const resize = marker ? Math.abs(delta) : Math.max(0, delta);
      previousQueueHeight = queueHeight;
      const drift = marker
        ? marker.getBoundingClientRect().top + queueHeight - originalTop
        : viewport.scrollHeight - viewport.clientHeight - viewport.scrollTop;
      const bottom = viewport.getBoundingClientRect().bottom;
      const top = tray.getBoundingClientRect().top;
      const pin = viewport.getAttribute('data-chat-pinned-to-bottom');
      const feedEdge = queue?.height ? queue.top : top;
      if (!viewport.isConnected || !tray.isConnected || (marker && !marker.isConnected)
        || pin !== expectedPin || Math.abs(drift) > resize + 1
        || Math.abs(top - trayTop) > 1 || Math.abs(bottom - feedEdge) > 1
        || (queue?.height && queue.bottom > top + 1)) {
        failure = JSON.stringify({ drift, resize, queueHeight, pin, bottom, feedEdge, top, trayTop });
        return;
      }
      requestAnimationFrame(sample);
    };
    sample();
    return async () => {
      for (let i = 0; i < 4; i++) await new Promise(requestAnimationFrame);
      return failure;
    };
  }, { marker, trayTop });
  return async (phase: string) => {
    expect(await monitor.evaluate(read => read()), phase).toBeNull();
  };
}

async function openTranscript({ page, integration }: ChromiumFixture, chatId: string, pinned: boolean) {
  const history = new Deferred<void>();
  const git = new Deferred<void>();
  await page.route('**/api/v1/chats/combined-messages', async route => {
    await history.promise;
    await route.continue();
  });
  await page.route('**/api/v1/git/quick-summary', async route => {
    await git.promise;
    await route.continue();
  });
  try {
    await page.goto(`${integration.garcon.baseUrl}/chat/${chatId}`, { waitUntil: 'domcontentloaded' });
    const tray = page.locator('[data-composer-status-bar]:visible');
    const feed = page.locator('[data-chat-scroll-viewport]:visible');
    const indicator = page.locator('[data-chat-initial-loading-indicator]');
    await expect(indicator).toBeVisible();
    const path = tray.locator('[data-composer-project-path]');
    await expect(path).toBeVisible();
    const loadingPath = await path.boundingBox();
    const loadingTop = await tray.evaluate(el => el.getBoundingClientRect().top);
    await expect(feed).toHaveAttribute('aria-busy', 'true');
    await feed.evaluate(el => {
      const probe = window as typeof window & { feedScrollEvents: number };
      probe.feedScrollEvents = 0;
      el.addEventListener('scroll', () => { probe.feedScrollEvents += 1; });
    });
    await feed.hover();
    await page.mouse.wheel(0, -200);
    await feed.dispatchEvent('scroll');
    expect(
      await feed.evaluate(() => (window as typeof window & { feedScrollEvents: number }).feedScrollEvents),
    ).toBeGreaterThan(0);
    await expect(indicator).toBeVisible();
    await expect(feed).toHaveAttribute('data-chat-pinned-to-bottom', 'true');
    history.resolve();
    await expect(indicator).toHaveCount(0);
    await expect(tray).toHaveAttribute('aria-busy', 'true');
    await expect(tray.locator('[data-git-summary-button]')).toHaveCount(0);
    expect(await path.boundingBox()).toEqual(loadingPath);
    await expect(feed).toHaveAttribute('data-chat-pinned-to-bottom', 'true');
    await expect.poll(() => feed.evaluate(el => el.scrollHeight > 2 * el.clientHeight
      && Math.abs(el.scrollHeight - el.clientHeight - el.scrollTop) <= 1)).toBe(true);
    const loadedTop = await tray.evaluate(el => el.getBoundingClientRect().top);
    expect(Math.abs(loadedTop - loadingTop)).toBeLessThanOrEqual(1);
    if (!pinned) {
      await feed.hover();
      const distance = await feed.evaluate(el => (el.scrollHeight - el.clientHeight) / 2);
      await page.mouse.wheel(0, -distance);
      await expect(feed).toHaveAttribute('data-chat-pinned-to-bottom', 'false');
    }
    const check = await observeReadingPosition(feed, pinned, loadingTop);
    git.resolve();
    await expect(tray.locator('[data-git-summary-button] button')).toBeVisible();
    expect((await path.boundingBox())?.x).toBe(loadingPath?.x);
    await check('Git discovery');
    return { feed, tray, check };
  } finally {
    history.resolve();
    git.resolve();
    await page.unrouteAll({ behavior: 'wait' });
  }
}

async function exerciseTray(fixture: ChromiumFixture, model: FakeClaudeModel, pinned: boolean) {
  const { page, integration } = fixture;
  const { client, directAgents, fakeProviders } = integration;
  const projectPath = integration.executionDirs.project;
  await initializeFixtureRepository(projectPath);
  const chatId = integration.newChatId();
  model.scriptTurn([claudeText(paragraphs('History', 70))]);
  const start = await client.startChat(liveClaudeStartRequest({
    chatId, projectPath, command: 'Synthetic history', permissionMode: 'bypassPermissions',
  }));
  expect((await client.waitForTurnTerminal(chatId, start.turnId)).type).toBe('agent-run-finished');
  const childId = integration.newChatId();
  const child = await client.startDirectChat({
    chatId: childId, content: 'Synthetic child', projectPath, agent: directAgents.openAi,
  });
  expect((await client.waitForTurnTerminal(childId, child.turnId)).type).toBe('agent-run-finished');

  const { feed, tray, check } = await openTranscript(fixture, chatId, pinned);
  const agents = tray.locator('[data-agents-trigger]');
  const transcriptHeight = () => feed.evaluate(el => el.scrollHeight);
  await expect(agents).toHaveCount(0);

  const partial = model.scriptHeldTurn([
    claudeText(paragraphs('Intermediate', 20)),
    claudeToolUse('toolu_scroll_read', 'Read', { file_path: join(projectPath, 'example.txt') }),
  ]);
  const final = model.scriptHeldTurn([claudeText(paragraphs('Final', 20))]);
  try {
    const turn = await client.runChat(liveClaudeRunRequest({
      chatId, command: 'Synthetic growing turn', permissionMode: 'bypassPermissions',
    }));
    await withTimeout(partial.requested, 15_000, () => 'Missing first model request');
    await expect(tray.locator('button[aria-label="Stop"]')).toBeVisible();
    await check('starting the turn');

    await client.createScheduledPrompt({
      expectedRevision: (await client.getScheduledPrompts()).revision,
      scheduledPrompt: {
        prompt: 'Synthetic reminder',
        schedule: { type: 'once', runAtUtc: '2099-01-02T09:00:00.000Z' },
        target: { type: 'existing-chat', chatId, busyBehavior: 'queue' },
      },
    });
    await expect(tray.locator('[data-scheduled-tasks-trigger]')).toBeVisible();
    await check('adding a scheduled task');

    await client.put('/api/v1/chats/parent', { chatId: childId, parentChatId: chatId });
    await expect(agents).toHaveAttribute('title', '0 active · 1 total');
    const prompt = 'Synthetic child work';
    const worker = fakeProviders.openAi.holdNext({ lastUserText: prompt });
    try {
      await client.runDirectChat({ chatId: childId, content: prompt, agent: directAgents.openAi });
      await worker.received;
      await expect(agents).toHaveAttribute('title', '1 active · 1 total');
      await check('activating the delegate');

      const queued = await client.enqueueNew(chatId, 'Synthetic queued input');
      const queue = page.locator('[data-queue-status-summary]');
      await expect(queue).toBeVisible();
      await check('adding queued input');

      const before = await transcriptHeight();
      partial.release();
      await withTimeout(final.requested, 15_000, () => 'Missing follow-up model request');
      await expect.poll(transcriptHeight).toBeGreaterThan(before);
      await expect(tray).toHaveAttribute('data-composer-status-bar', 'processing');
      await check('intermediate output');

      await client.deleteQueued({ chatId, entryId: queued.entryId, clientRequestId: crypto.randomUUID() });
      await expect(queue).toHaveCount(0);
      await check('clearing queued input');
    } finally {
      worker.releaseEcho();
    }
    await expect(agents).toHaveAttribute('title', '0 active · 1 total');
    await client.put('/api/v1/chats/parent', { chatId: childId, parentChatId: null });
    await expect(agents).toHaveCount(0);
    await check('removing Agents');

    const intermediate = await transcriptHeight();
    final.release();
    expect((await client.waitForTurnTerminal(chatId, turn.turnId)).type).toBe('agent-run-finished');
    await expect.poll(transcriptHeight).toBeGreaterThan(intermediate);
    await expect(tray).toHaveAttribute('data-composer-status-bar', 'idle');
    if (pinned) await expect(feed.getByText('Final paragraph 20.', { exact: true })).toBeInViewport();
    await check('final output and return to idle');
  } finally {
    partial.release();
    final.release();
  }
}

for (const pinned of [true, false]) {
  const position = pinned ? 'bottom pin' : 'reading position';
  test.each([1280, 375])(`tray and queue preserve the ${position} during a growing turn at %ipx`, async width => {
    const environment = await startScriptedClaudeTestEnvironment();
    try {
      await withChromiumFixture(`tray-scroll-${width}-${pinned}`, async fixture => {
        await fixture.page.setViewportSize({ width, height: 850 });
        await exerciseTray(fixture, environment.model, pinned);
      }, undefined, { serverEnvironment: environment.serverEnvironment });
    } finally {
      environment.dispose();
    }
  }, 120_000);
}
