import { test } from 'bun:test';
import { join } from 'node:path';
import { expect } from 'playwright/test';
import type { Locator } from 'playwright';
import { AssistantMessage, CodexSubagentToolUseMessage } from '../../../contract/chat-types.js';
import { LedgerFixture } from '../../support/ledger-fixture.js';
import { withChromiumFixture } from '../../support/chromium-fixture.js';
import { initializeFixtureRepository } from '../../support/git-fixture.js';
import { seedLocalSettings } from '../../support/local-settings-seed.js';
import { createSidebarDelegationFixture } from '../../support/sidebar-delegation-fixture.js';
import { canonicalWorkspaceSnapshot } from '../../../web/src/lib/workspace/canonical-layout.js';
import { serializeWorkspaceLayout } from '../../../web/src/lib/workspace/layout-schema.js';
import { reduceWorkspaceLayout } from '../../../web/src/lib/workspace/workspace-layout.svelte.js';

async function expectCounts(trigger: Locator, active: number, total: number) {
  const description = `${active} active · ${total} total`;
  await expect(trigger).toHaveAttribute('aria-describedby', /\S/);
  await expect(trigger).toHaveAccessibleDescription(description);
  await expect(trigger).toHaveAttribute('title', description);
  await expect(trigger).toHaveText(active ? String(active) : '', { useInnerText: true });
}

async function expectTrayActions(tray: Locator, ...following: ('Commit' | 'Stop')[]) {
  await expect(tray).toHaveAttribute('data-composer-status-bar', following.includes('Stop') ? 'processing' : 'idle');
  await expect.poll(() => tray.evaluate(element => {
    const style = getComputedStyle(element);
    const bounds = element.getBoundingClientRect();
    const left = bounds.left + element.clientLeft + parseFloat(style.paddingLeft);
    const right = bounds.left + element.clientLeft + element.clientWidth - parseFloat(style.paddingRight);
    const leading = element.querySelector('[data-composer-project-path], [data-slot="loading-status-spinner"]');
    const actions = [
      ['Agents', element.querySelector('[data-agents-trigger]')],
      ['Commit', element.querySelector('[data-git-summary-button] button')],
      ['Stop', element.querySelector('button[aria-label="Stop"]')],
    ] as const;
    const boxes = actions.flatMap(([name, button]) => button ? [{ name, box: button.getBoundingClientRect() }] : []);
    const first = boxes[0]?.box;
    if (!leading || !first) return null;
    const start = leading.getBoundingClientRect();
    return {
      actions: boxes.map(({ name }) => name),
      leftAligned: Math.abs(start.left - left) <= 1 && start.right < first.left,
      rightAligned: Math.abs(boxes.at(-1)!.box.right - right) <= 1,
      compact: boxes.every(({ box }, index) => {
        const gap = box.left - (boxes[index - 1]?.box.right ?? box.left);
        return box.width > 0 && Math.abs(box.y + box.height / 2 - first.y - first.height / 2) <= 1 &&
          (!index || (gap >= 4 && gap <= 16));
      }),
    };
  })).toEqual({ actions: ['Agents', ...following], leftAligned: true, rightAligned: true, compact: true });
}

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
    const trigger = page.locator('[data-agents-trigger]:visible');
    const search = page.getByLabel('Search agents', { exact: true });
    const rows = page.locator('[data-delegated-chat-id]:visible');
    const ids = () => rows.evaluateAll(elements => elements.map(element => element.getAttribute('data-delegated-chat-id')));
    const owner = page.locator('[data-conversation-panel-composer-anchor="true"]');
    phase('checking archived and idle children independently of sidebar visibility');
    const tray = owner.locator('[data-composer-status-bar]');
    await expectTrayActions(tray);
    await expect(trigger).toHaveAccessibleName('Agents');
    await expectCounts(trigger, 0, 2);
    await expect(trigger.locator('svg')).toBeVisible();
    await expect(trigger).toHaveCSS('animation-name', 'none');
    const idleBorder = await trigger.evaluate(element => getComputedStyle(element).borderTopColor);
    await trigger.click();
    await expect(search).toBeFocused();
    await expect.poll(ids).toEqual([a2, a1]);
    await expect(page.getByText('Delegated chats', { exact: true })).toBeVisible();
    await expect(page.getByText('Subagents', { exact: true })).toBeHidden();
    await search.fill('  ChILd  ');
    await expect.poll(ids).toEqual([a2, a1]);
    await search.fill('recent activity');
    await expect(rows).toHaveCount(0);
    await expectCounts(trigger, 0, 2);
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
      await expectCounts(trigger, 1, 2);
      await expect(trigger).toHaveCSS('animation-name', 'none');
      await expect(trigger).not.toHaveCSS('border-top-color', idleBorder);
      await expect(spinner).toHaveCSS('animation-name', 'none');
    } finally {
      child.releaseEcho();
    }
    await expect(spinner).toBeHidden();

    phase('retaining search through processing and switching by keyboard');
    const originalTrigger = await trigger.elementHandle();
    const content = 'Synthetic running parent';
    const held = fakeProviders.openAi.holdNext({ lastUserText: content });
    try {
      await client.runDirectChat({ chatId: a, content, agent: directAgents.openAi });
      await held.received;
      await expect(owner.locator('[data-composer-status-bar="processing"]')).toBeVisible();
      await expectCounts(trigger, 0, 2);
      await expectTrayActions(tray, 'Stop');
      expect(await trigger.evaluate((button, original) => button === original, originalTrigger)).toBe(true);
      await expect(search).toHaveValue('second');
      await expect(search).toBeFocused();
      await search.press('ArrowDown');
      await page.keyboard.press('Enter');
      await expect(owner).toHaveAttribute('data-conversation-panel-chat-id', a2);
      await expect(page).toHaveURL(`${integration.garcon.baseUrl}/chat/${a2}`);
      await expect(search).toBeHidden();
      await expect(owner.locator('[data-agents-trigger]')).toHaveCount(0);
      phase('showing the first child and dismissing the picker on last removal');
      await client.put('/api/v1/chats/parent', { chatId: b1, parentChatId: a2 });
      await expectCounts(trigger, 0, 1);
      await trigger.click();
      await expect.poll(ids).toEqual([b1]);
      await client.deleteChat(b1);
      await expect(rows).toHaveCount(0);
      await expect(search).toBeHidden();
      await expect(owner.locator('[data-agents-trigger]')).toHaveCount(0);
    } finally {
      held.releaseEcho();
    }

    phase('opening the archived child from a narrow mobile dialog');
    await page.setViewportSize({ width: 320, height: 640 });
    await page.goto(parentUrl);
    await expect(page.locator('.mobile-shell')).toBeVisible();
    await expectTrayActions(tray);
    await trigger.click();
    const dialog = page.getByRole('dialog').filter({ has: search });
    await expect(dialog).toBeInViewport({ ratio: 0.99 });
    await expect(search).toHaveValue('');
    await search.fill('FIRST');
    await expect.poll(ids).toEqual([a1]);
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
        await expect(tray).toBeInViewport();
        await expect.poll(async () => {
          const feed = (await panel.locator('[data-chat-scroll-viewport]').boundingBox())!;
          const box = (await tray.boundingBox())!;
          return box.y - (feed.y + feed.height);
        }).toBeGreaterThanOrEqual(-1);
      }
      await right.locator('[data-chat-scroll-viewport]').click();
      await expect(right).toHaveAttribute('data-conversation-panel-command-owner', 'true');
      await expect(left).not.toHaveAttribute('data-conversation-panel-command-owner', 'true');
      await expect(right.locator('[data-agents-trigger]')).toHaveCount(0);
      await left.locator('[data-agents-trigger]').click();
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

test('Agents combines native and delegated activity and jumps to an earlier native tool', async () => {
  await withChromiumFixture('mixed-agents', async ({ page, integration, assertNoBrowserErrors }, phase) => {
    await initializeFixtureRepository(integration.dirs.project);
    const { b, b1 } = await createSidebarDelegationFixture(integration);
    const timestamp = '2026-01-01T00:00:00Z';
    const synthetic = [
      new CodexSubagentToolUseMessage(timestamp, 'synthetic-review', 'spawn_agent', {
        taskName: 'review-worker', model: 'synthetic-model',
      }),
      new CodexSubagentToolUseMessage(timestamp, 'synthetic-wait', 'wait_agent', {
        targets: ['finished-worker', 'paused-worker'],
        agentStates: { 'finished-worker': { status: 'completed' }, 'paused-worker': { status: 'interrupted' } },
      }),
      new AssistantMessage(timestamp, 'Synthetic transcript paragraph.\n\n'.repeat(100)),
    ];
    await integration.restartGarcon({
      beforeStart: async () => {
        const ledger = new LedgerFixture(join(integration.dirs.workspace, 'transcript-ledgers'));
        try {
          const view = ledger.currentView(b)!;
          ledger.append(b, view.viewId, synthetic.map(message => ({
            kind: 'provider-row', at: timestamp, message, providerMeta: null,
          })));
        } finally {
          ledger.close();
        }
      },
    });
    const { client, directAgents, fakeProviders } = integration;
    await page.emulateMedia({ reducedMotion: 'no-preference' });
    await page.addInitScript(seedLocalSettings, { reduceMotion: false });
    using holds = new DisposableStack();
    async function holdTurn(chatId: string, content: string) {
      const held = fakeProviders.openAi.holdNext({ lastUserText: content });
      holds.defer(() => held.releaseEcho());
      await client.runDirectChat({ chatId, content, agent: directAgents.openAi });
      await held.received;
    }
    await holdTurn(b, 'Synthetic mixed parent');
    await page.goto(`${integration.garcon.baseUrl}/chat/${b}`);
    const trigger = page.locator('[data-agents-trigger]');
    await expectCounts(trigger, 1, 4);
    await holdTurn(b1, 'Synthetic mixed child');
    await expectCounts(trigger, 2, 4);

    const tray = page.locator('[data-composer-status-bar]:visible');
    await expect(page.getByRole('button', { name: 'Agents', exact: true })).toHaveCount(1);
    await expectTrayActions(tray, 'Commit', 'Stop');

    phase('checking synchronized borders and system reduced motion');
    const pulse = 'composer-thinking-border-pulse';
    await expect(trigger).toHaveCSS('animation-name', pulse);
    const composer = page.locator('[data-composer]:visible');
    await expect(composer).toHaveCSS('animation-name', pulse);
    await expect(trigger).toHaveCSS('animation-duration', await composer.evaluate(element => getComputedStyle(element).animationDuration));
    await expect.poll(() => trigger.evaluate((button, name) => {
      const progress = (element: Element) => element.getAnimations()
        .find(animation => animation instanceof CSSAnimation && animation.animationName === name)
        ?.effect?.getComputedTiming().progress;
      const badge = progress(button);
      const composerPhase = progress(document.querySelector('[data-composer]')!);
      if (badge == null || composerPhase == null) return 1;
      const difference = Math.abs(badge - composerPhase);
      return Math.min(difference, 1 - difference);
    }, pulse)).toBeLessThan(0.08);
    await page.emulateMedia({ reducedMotion: 'reduce' });
    await expect(trigger).toHaveCSS('animation-name', 'none');
    await expectCounts(trigger, 2, 4);

    phase('filtering both sections without changing counts and jumping within the same chat');
    const viewport = page.locator('[data-chat-scroll-viewport]:visible');
    const tool = page.locator('#tool-input-synthetic-review');
    await expect.poll(() => viewport.evaluate(element => element.scrollTop)).toBeGreaterThan(500);
    await expect(tool).not.toBeInViewport();
    await trigger.click();
    const native = page.locator('[data-subagent-id]');
    await expect(page.locator('[data-delegated-chat-id]')).toHaveCount(1);
    await expect(page.getByText('Subagents', { exact: true })).toBeVisible();
    await expect(native).toHaveCount(3);
    await expect(native.filter({ hasText: 'finished-worker' })).toContainText('Completed');
    await expect(native.filter({ hasText: 'paused-worker' })).toContainText('Interrupted');
    const search = page.getByLabel('Search agents', { exact: true });
    await search.fill('  ReViEW  ');
    await expect(page.locator('[data-delegated-chat-id]')).toHaveCount(0);
    await expect(page.getByText('Delegated chats', { exact: true })).toBeHidden();
    await expect(native).toHaveCount(1);
    await expect(native).toContainText('review-worker');
    await expectCounts(trigger, 2, 4);
    await search.press('Enter');
    await expect(native).toBeHidden();
    await expect(tool).toBeInViewport();
    await expect(trigger).toBeFocused();
    await expect(page).toHaveURL(`${integration.garcon.baseUrl}/chat/${b}`);

    phase('keeping hidden native tools counted but skipping their jumps');
    await page.evaluate(seedLocalSettings, { hiddenToolTypes: ['codex-subagent-tool-use'] });
    await page.reload();
    await expectCounts(trigger, 2, 4);
    await trigger.click();
    await expect(native).toHaveCount(3);
    for (const row of await native.all()) await expect(row).toBeDisabled();
    await search.press('ArrowDown');
    await expect(page.locator('[data-delegated-chat-id]')).toHaveAttribute('aria-selected', 'true');

    phase('checking the narrow Git tray before and after processing');
    await search.press('Escape');
    await page.setViewportSize({ width: 320, height: 640 });
    await expect(page.locator('.mobile-shell')).toBeVisible();
    await expectTrayActions(tray, 'Commit', 'Stop');
    holds.dispose();
    await expectTrayActions(tray, 'Commit');
    await page.setViewportSize({ width: 1440, height: 900 });
    await expect(page.locator('.mobile-shell')).toHaveCount(0);
    await expectTrayActions(tray, 'Commit');
    assertNoBrowserErrors();
  });
}, 120_000);
