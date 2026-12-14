import { test } from 'bun:test';
import { expect } from 'playwright/test';
import { withChromiumFixture } from '../../support/chromium-fixture.js';
import { seedLocalSettings } from '../../support/local-settings-seed.js';
import { createSidebarDelegationFixture } from '../../support/sidebar-delegation-fixture.js';
import { canonicalWorkspaceSnapshot } from '../../../web/src/lib/workspace/canonical-layout.js';
import { serializeWorkspaceLayout } from '../../../web/src/lib/workspace/layout-schema.js';
import { reduceWorkspaceLayout } from '../../../web/src/lib/workspace/workspace-layout.svelte.js';

test('delegated chats filter recent direct children and navigate while the parent runs', async () => {
  await withChromiumFixture('delegated-chats', async ({ page, integration, assertNoBrowserErrors }, phase) => {
    const { a, a1, a2, b1 } = await createSidebarDelegationFixture(integration);
    const { client, directAgents, fakeProviders } = integration;
    await client.put('/api/v1/chats/parent', { chatId: b1, parentChatId: a1 });
    await client.toggleArchive(a1);
    const latest = await client.runDirectChat({
      chatId: a2, content: 'Synthetic recent activity', agent: directAgents.openAi,
    });
    await client.waitForTurnTerminal(a2, latest.turnId);
    await page.emulateMedia({ reducedMotion: 'no-preference' });
    await page.addInitScript(seedLocalSettings, { sidebarHideIdleDelegatedChats: true, reduceMotion: true });
    const parentUrl = `${integration.garcon.baseUrl}/chat/${a}`;
    await page.goto(parentUrl);
    const trigger = page.getByRole('button', { name: 'Delegated chats', exact: true });
    const search = page.getByLabel('Search by title', { exact: true });
    const rows = page.locator('[data-delegated-chat-id]:visible');
    const ids = () => rows.evaluateAll(elements => elements.map(element => element.getAttribute('data-delegated-chat-id')));
    const owner = page.locator('[data-conversation-panel-composer-anchor="true"]');
    phase('checking archived and idle children independently of sidebar visibility');
    await expect(trigger).toContainText('2');
    await trigger.click();
    await expect(search).toBeFocused();
    await expect.poll(ids).toEqual([a2, a1]);
    await search.fill('  ChILd  ');
    await expect.poll(ids).toEqual([a2, a1]);
    await search.fill('recent activity');
    await expect(rows).toHaveCount(0);
    await search.fill('  FiRsT  ');
    await expect.poll(ids).toEqual([a1]);
    await search.press('Escape');
    await expect(trigger).toBeFocused();
    await trigger.click();
    await expect(search).toHaveValue('');
    await search.fill('second');
    await expect.poll(ids).toEqual([a2]);

    phase('respecting app Reduce Motion for a working child in the picker');
    const childPrompt = 'Synthetic working delegate';
    const child = fakeProviders.openAi.holdNext({ lastUserText: childPrompt });
    const spinner = page.locator(`[data-delegated-chat-id="${a2}"] .chat-processing-spinner`);
    try {
      await client.runDirectChat({ chatId: a2, content: childPrompt, agent: directAgents.openAi });
      await child.received;
      await expect(spinner).toBeVisible();
      await expect(spinner).toHaveCSS('animation-name', 'none');
    } finally {
      child.releaseEcho();
    }
    await expect(spinner).toBeHidden();

    phase('retaining search through processing and switching by keyboard');
    const content = 'Synthetic running parent';
    const held = fakeProviders.openAi.holdNext({ lastUserText: content });
    try {
      await client.runDirectChat({ chatId: a, content, agent: directAgents.openAi });
      await held.received;
      await expect(owner.locator('[data-composer-status-bar="processing"]')).toBeVisible();
      await expect(search).toHaveValue('second');
      await expect(search).toBeFocused();
      await search.press('ArrowDown');
      await page.keyboard.press('Enter');
      await expect(owner).toHaveAttribute('data-conversation-panel-chat-id', a2);
      await expect(page).toHaveURL(`${integration.garcon.baseUrl}/chat/${a2}`);
      await expect(search).toBeHidden();
      await expect(trigger).toContainText('0');
      await trigger.click();
      await expect(search).toBeVisible();
      await expect(rows).toHaveCount(0);
      phase('updating an open picker after reparenting and deletion');
      await client.put('/api/v1/chats/parent', { chatId: b1, parentChatId: a2 });
      await expect.poll(ids).toEqual([b1]);
      await client.deleteChat(b1);
      await expect(rows).toHaveCount(0);
      await expect(search).toBeVisible();
    } finally {
      held.releaseEcho();
    }

    phase('opening the archived child from a narrow mobile dialog');
    await page.setViewportSize({ width: 320, height: 640 });
    await page.goto(parentUrl);
    await expect(page.locator('.mobile-shell')).toBeVisible();
    await trigger.click();
    const dialog = page.getByRole('dialog').filter({ has: search });
    await expect(dialog).toBeInViewport({ ratio: 0.99 });
    await expect(search).toHaveValue('');
    await dialog.locator(`[data-delegated-chat-id="${a1}"]`).click();
    await expect(dialog).toBeHidden();
    await expect(owner).toHaveAttribute('data-conversation-panel-chat-id', a1);
    assertNoBrowserErrors();
  });
}, 120_000);

for (const swap of [true, false]) {
  test(`delegated chat selection ${swap ? 'swaps' : 'focuses'} an open child across split windows`, async () => {
    await withChromiumFixture(`delegated-chats-split-${swap}`, async ({ page, integration, assertNoBrowserErrors }) => {
      const { a, a1 } = await createSidebarDelegationFixture(integration);
      await page.addInitScript(seedLocalSettings, { swapDraggedOpenChats: swap });
      const layout = reduceWorkspaceLayout(canonicalWorkspaceSnapshot(), [
        { type: 'close-window', windowId: 'window-files' },
        { type: 'set-window-chat', windowId: 'window-main', chatId: a },
        { type: 'open-chat-in-new-window', chatId: a1, targetWindowId: 'window-main',
          edge: 'right', newWindowId: 'window-right', partitionId: 'partition-delegates' },
      ]);
      await page.goto(`${integration.garcon.baseUrl}/chat/${a}`);
      await page.evaluate(value => localStorage.setItem('workspace_layout_v2', JSON.stringify(value)), serializeWorkspaceLayout(layout));
      await page.reload();
      const left = page.locator('[data-conversation-panel="chat-view:window-main"]');
      const right = page.locator('[data-conversation-panel="chat-view:window-right"]');
      const identity = 'data-conversation-panel-chat-id';
      await expect(left).toHaveAttribute(identity, a);
      await expect(right).toHaveAttribute(identity, a1);
      await left.locator('[data-chat-scroll-viewport]').click();
      await expect(left).toHaveAttribute('data-conversation-panel-command-owner', 'true');
      const draft = page.locator('[data-composer] textarea');
      await draft.fill('Synthetic parent draft');
      for (const panel of [left, right]) {
        const tray = panel.locator('[data-composer-status-bar="idle"]');
        await expect(tray.locator('[data-delegated-chats-trigger]')).toBeInViewport();
        await expect.poll(async () => {
          const feed = (await panel.locator('[data-chat-scroll-viewport]').boundingBox())!;
          const box = (await tray.boundingBox())!;
          return box.y - (feed.y + feed.height);
        }).toBeGreaterThanOrEqual(-1);
      }
      await right.locator('[data-chat-scroll-viewport]').click();
      await expect(right).toHaveAttribute('data-conversation-panel-command-owner', 'true');
      await expect(left).not.toHaveAttribute('data-conversation-panel-command-owner', 'true');
      await left.locator('[data-delegated-chats-trigger]').click();
      await page.locator(`[data-delegated-chat-id="${a1}"]`).click();
      await expect(page.locator('[data-delegated-chat-id]:visible')).toHaveCount(0);
      await expect(swap ? left : right).toHaveAttribute('data-conversation-panel-command-owner', 'true');
      await expect(left).toHaveAttribute(identity, swap ? a1 : a);
      await expect(right).toHaveAttribute(identity, swap ? a : a1);
      await expect(draft).toHaveValue('');
      await (swap ? right : left).locator('[data-chat-scroll-viewport]').click();
      await expect(draft).toHaveValue('Synthetic parent draft');
      assertNoBrowserErrors();
    });
  }, 120_000);
}
