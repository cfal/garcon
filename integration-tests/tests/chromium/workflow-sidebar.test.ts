import { expect, test } from 'bun:test';
import { readFile, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { expect as browserExpect } from 'playwright/test';
import type {
  Locator, Page, Request, Response, WebSocket as BrowserWebSocket, WebSocketRoute,
} from 'playwright';
import type {
  WorkflowDefinition, WorkflowRun, WorkflowRunDetail, WorkflowRunResponse,
} from '../../../contract/workflow-types.js';
import { authenticateChromiumContext, withChromiumFixture } from '../../support/chromium-fixture.js';
import { Deferred } from '../../support/deferred.js';
import type { IntegrationFixture } from '../../support/integration-fixture.js';
import { seedLocalSettings } from '../../support/local-settings-seed.js';
import { dismissWorkflowSetup, runSurface } from '../../support/workflow-browser.js';
import { workflowRunHref } from '../../../web/src/lib/workflows/runs/workflow-run-link.js';
import {
  instantSource,
  launchAgentRun,
  launchInstantRun,
  launchWorkflow,
  saveWorkflowSource,
  seedChat,
  singleFileWorkflowBundle,
  waitForRunDetail,
} from '../../support/workflow-runs.js';

const BASE = '/api/v1/workflows';
const CHAT_LIST_PATH = '/api/v1/chats';
const REMOVED_SIDEBAR_PATH = `${BASE}/runs/sidebar`;
const CHATS_DIALOG = { name: 'Chats', exact: true } as const;

function decisionSource(name: string): string {
  return `async def run(wf, inputs):
    return (await wf.ask("Continue?", name="gate", choices=[{"id": "continue"}]))["choice"]
workflow(name=${JSON.stringify(name)}, run=run)
`;
}

async function launchDecisionRun(integration: IntegrationFixture, name: string): Promise<WorkflowRun> {
  const source = await saveWorkflowSource(integration.client, singleFileWorkflowBundle(decisionSource(name)), name);
  const run = await launchWorkflow(integration, source);
  await waitForRunDetail(
    integration,
    run.runId,
    detail => detail.run.status === 'awaiting-decision' && detail.pending.length === 1,
  );
  return run;
}

async function openSidebar(
  page: Page,
  integration: IntegrationFixture,
  path = '',
): Promise<Locator> {
  await page.goto(`${integration.garcon.baseUrl}${path}`);
  await dismissWorkflowSetup(page);
  const sidebar = page.locator('[data-workspace-chat-list]');
  await browserExpect(sidebar).toBeVisible();
  return sidebar;
}

interface ListRequests {
  readonly chatList: () => number;
  readonly removedSidebar: () => number;
}

function isChatListRequest(request: Request): boolean {
  return request.method() === 'GET' && new URL(request.url()).pathname === CHAT_LIST_PATH;
}

function isChatListResponse(response: Response): boolean {
  return isChatListRequest(response.request());
}

const isChatListPath = (url: URL) => url.pathname === CHAT_LIST_PATH;

function listFailure(sidebar: Locator): Locator {
  return sidebar.locator('[data-slot="sidebar-list-status"][data-sidebar-list-status="failed"]');
}

function listRetry(sidebar: Locator): Locator {
  return sidebar.locator('[data-sidebar-list-retry]');
}

function runsNotice(scope: Locator | Page): Locator {
  return scope.locator('[data-slot="sidebar-workflow-runs-notice"]');
}

function trackListRequests(page: Page): ListRequests {
  let chatList = 0;
  let removedSidebar = 0;
  page.on('request', (request) => {
    const pathname = new URL(request.url()).pathname;
    if (pathname === REMOVED_SIDEBAR_PATH) removedSidebar += 1;
    if (isChatListRequest(request)) chatList += 1;
  });
  return { chatList: () => chatList, removedSidebar: () => removedSidebar };
}

function searchDialog(page: Page): Locator {
  return page.getByRole('dialog', { name: 'Search chats...', exact: true });
}

function searchResults(page: Page): Locator {
  return searchDialog(page).locator('[data-slot="search-dialog-results"]');
}

async function expectNoApplyRow(page: Page): Promise<void> {
  const dialog = searchDialog(page);
  await browserExpect(dialog.locator('[data-sidebar-apply-filter]')).toHaveCount(0);
  await browserExpect(dialog.getByRole('button', { name: /^Apply\b/ })).toHaveCount(0);
}

const activateByTouch = (control: Locator) => control.tap();

async function openSearch(
  sidebar: Locator,
  page: Page,
  query: string,
  activate: (control: Locator) => Promise<void> = control => control.click(),
): Promise<Locator> {
  await activate(sidebar.getByRole('button', { name: 'Search chats...', exact: true }));
  const input = searchDialog(page).getByRole('textbox');
  await input.fill(query);
  await expectNoApplyRow(page);
  return input;
}

async function applySidebarSearch(sidebar: Locator, page: Page, query: string): Promise<void> {
  const input = await openSearch(sidebar, page, query);
  await input.press('Enter');
  await browserExpect(searchDialog(page)).toHaveCount(0);
  await browserExpect(sidebar.locator('[data-slot="active-search-banner"]')).toBeVisible();
}

async function clearSidebarSearch(sidebar: Locator): Promise<void> {
  await sidebar
    .locator('[data-slot="active-search-banner"]')
    .getByRole('button', { name: 'Clear search', exact: true })
    .click();
  await browserExpect(sidebar.locator('[data-slot="active-search-banner"]')).toHaveCount(0);
}

function workflowRow(sidebar: Locator, runId: string): Locator {
  return sidebar.locator(`[data-sidebar-workflow-key="run:${runId}"]`);
}

function chatRow(sidebar: Locator, chatId: string): Locator {
  return sidebar.locator(`[data-sidebar-virtual-row="${chatId}"]`);
}

async function expectRunStateBadge(row: Locator, expected: 'Pinned' | 'Archived' | null): Promise<void> {
  const badge = row.locator('[data-slot="sidebar-chat-state-badge"]');
  if (expected === null) {
    await browserExpect(badge).toHaveCount(0);
    return;
  }
  await browserExpect(badge).toBeVisible();
  await browserExpect(badge).toHaveText(expected);
}

async function expectRootAlignment(sidebar: Locator, chatId: string, runId: string): Promise<void> {
  const row = workflowRow(sidebar, runId);
  await browserExpect(row.locator('[data-sidebar-workflow-disclosure]')).toHaveCount(0);
  await browserExpect(row.locator(':scope > button[data-sidebar-workflow-run]:first-child')).toBeVisible();
  const chat = chatRow(sidebar, chatId).locator('[data-slot="chat-summary-header"]');
  const title = row.locator('[data-slot="sidebar-workflow-run-title"]');
  const left = (header: Locator) => header.evaluate(element => element.getBoundingClientRect().left);
  await browserExpect.poll(async () => Math.abs(await left(title) - await left(chat))).toBeLessThanOrEqual(1);
}

async function expectRunHeaderParity(sidebar: Locator, chatId: string, runId: string): Promise<void> {
  await expectRootAlignment(sidebar, chatId, runId);
  const chatTime = chatRow(sidebar, chatId).locator('[data-slot="sidebar-chat-timestamp-badge"]');
  const title = workflowRow(sidebar, runId).locator('[data-slot="sidebar-workflow-run-title"]');
  const runTime = title.locator('[data-slot="sidebar-chat-timestamp-badge"]');
  await browserExpect(chatTime).toBeVisible();
  await browserExpect(runTime).toBeVisible();
  const right = (element: Locator) => element.evaluate(node => node.getBoundingClientRect().right);
  await browserExpect.poll(async () => Math.abs(await right(chatTime) - await right(runTime))).toBeLessThanOrEqual(1);
  await browserExpect(title.locator(':scope > span[title]:first-child')).toBeVisible();
  await browserExpect.poll(() => title.evaluate(node => node.scrollWidth - node.clientWidth)).toBeLessThanOrEqual(1);
}

async function expectSingleChildBadge(sidebar: Locator, runId: string): Promise<void> {
  const row = workflowRow(sidebar, runId);
  const badge = row.locator('[data-sidebar-branch-summary]');
  await browserExpect(badge).toHaveCount(1);
  await browserExpect(badge.locator('svg + span[aria-hidden="true"]')).toHaveText('1');
  await browserExpect(row.locator('[data-sidebar-workflow-jump-overflow]')).toHaveCount(0);
}

async function expectDesktopMenuHover(sidebar: Locator, runId: string): Promise<void> {
  const trigger = sidebar.locator(`[data-sidebar-run-menu="${runId}"]`);
  const row = workflowRow(sidebar, runId);
  const time = row.locator('[data-slot="sidebar-chat-timestamp-badge"]');
  const visible = (element: Locator) => element.evaluate(node =>
    node.checkVisibility({ opacityProperty: true, visibilityProperty: true }),
  );
  const visibility = () => Promise.all([visible(trigger), visible(time)]);
  await sidebar.page().mouse.move(0, 0);
  await browserExpect.poll(visibility).toEqual([false, true]);
  await row.hover();
  await browserExpect.poll(visibility).toEqual([true, false]);
  await sidebar.page().mouse.move(0, 0);
  await browserExpect.poll(visibility).toEqual([false, true]);
}

async function toggleRunBranch(
  sidebar: Locator,
  runId: string,
  action: 'Collapse' | 'Expand',
): Promise<void> {
  const trigger = sidebar.locator(`[data-sidebar-run-menu="${runId}"]`);
  const item = sidebar.page().getByRole('menuitem', { name: `${action} delegated chats`, exact: true });
  await trigger.click();
  await item.click();
  await browserExpect(item).toHaveCount(0);
}

async function expectMatchingRowHeights(sidebar: Locator, chatId: string, runId: string): Promise<void> {
  const measure = (row: Locator) => row.evaluate(element => {
    const item = element.closest('[data-sidebar-virtual-item]');
    const content = element.querySelector('[data-sidebar-virtual-row-content]');
    if (!item || !content) throw new Error('Missing virtual row or content');
    return {
      virtual: item.getBoundingClientRect().height,
      wrapper: element.getBoundingClientRect().height,
      content: content.getBoundingClientRect().height,
    };
  });
  const chat = await measure(chatRow(sidebar, chatId));
  const run = await measure(chatRow(sidebar, runId));
  expect(chat.content).toBeGreaterThan(0);
  expect(chat.wrapper).toBe(chat.virtual);
  expect(run).toEqual(chat);
  const runBody = await workflowRow(sidebar, runId).boundingBox();
  expect(runBody?.height).toBe(chat.content);
}

async function expectNoChatOperations(sidebar: Locator, runId: string): Promise<void> {
  const row = workflowRow(sidebar, runId);
  await browserExpect(row).toBeVisible();
  await browserExpect(row.locator('[data-sidebar-virtual-row]')).toHaveCount(0);
  await browserExpect(row.locator('input[type="checkbox"]')).toHaveCount(0);
  await browserExpect(row.getByRole('button', { name: 'Chat actions', exact: true })).toHaveCount(0);
  await browserExpect(row.locator('[data-workflow-stop]')).toHaveCount(0);
  await browserExpect(row.getByRole('button', { name: 'Stop', exact: true })).toHaveCount(0);
  await browserExpect(row.getByRole('button', { name: 'Archive', exact: true })).toHaveCount(0);
  expect(
    await row.evaluate(
      element => element.getAttribute('draggable') === 'true' || element.querySelector('[draggable="true"]') !== null,
    ),
  ).toBe(false);
}

async function sidebarRowOrder(sidebar: Locator): Promise<string[]> {
  return sidebar.locator('[data-sidebar-virtual-list] [data-sidebar-virtual-item]').evaluateAll((items) =>
    items.map((item) => {
      const chat = item.querySelector('[data-sidebar-virtual-row]');
      const workflow = item.querySelector('[data-sidebar-workflow-key]');
      if (workflow) return `workflow:${workflow.getAttribute('data-sidebar-workflow-key')}`;
      if (chat) return `chat:${chat.getAttribute('data-sidebar-virtual-row')}`;

      return '';
    }),
  );
}

async function sidebarRowDepth(sidebar: Locator, key: string): Promise<number> {
  const selector = key.startsWith('chat:')
    ? `[data-sidebar-virtual-row="${key.slice(5)}"]`
    : `[data-sidebar-workflow-key="${key.slice(9)}"]`;
  const depth = await sidebar.locator(selector).getAttribute('data-sidebar-row-depth');
  return Number(depth);
}

async function settleFrames(page: Page): Promise<void> {
  await page.evaluate(
    () => new Promise<void>((resolve) => requestAnimationFrame(() => requestAnimationFrame(() => resolve()))),
  );
}

interface SidebarAnchor {
  key: string;
  offset: number;
}

async function topVisibleSidebarRow(page: Page): Promise<SidebarAnchor | null> {
  return page.evaluate(() => {
    const viewport = [...document.querySelectorAll<HTMLElement>('[data-scroll-area-viewport]')]
      .find(element => element.querySelector('[data-sidebar-virtual-list]'));
    if (!viewport) return null;
    const bounds = viewport.getBoundingClientRect();
    let best: { key: string; offset: number; top: number } | null = null;
    for (const item of viewport.querySelectorAll<HTMLElement>('[data-sidebar-virtual-item]')) {
      const rect = item.getBoundingClientRect();
      if (rect.bottom <= bounds.top + 0.5 || rect.top >= bounds.bottom - 0.5) continue;
      const chat = item.querySelector<HTMLElement>('[data-sidebar-virtual-item="chat"] [data-sidebar-virtual-row]');
      const workflow = item.querySelector<HTMLElement>('[data-sidebar-workflow-key]');
      const key = chat
        ? `chat:${chat.getAttribute('data-sidebar-virtual-row')}`
        : workflow
          ? `workflow:${workflow.getAttribute('data-sidebar-workflow-key')}`
          : null;
      if (!key) continue;
      if (!best || rect.top < best.top) {
        best = { key, offset: Math.round(rect.top - bounds.top), top: rect.top };
      }
    }
    return best ? { key: best.key, offset: best.offset } : null;
  });
}

async function firstFullyVisibleChatId(page: Page): Promise<string> {
  const chatId = await page.evaluate(() => {
    const viewport = [...document.querySelectorAll<HTMLElement>('[data-scroll-area-viewport]')]
      .find(element => element.querySelector('[data-sidebar-virtual-list]'));
    if (!viewport) return null;
    const bounds = viewport.getBoundingClientRect();
    for (const row of viewport.querySelectorAll<HTMLElement>('[data-sidebar-virtual-item="chat"] [data-sidebar-virtual-row]')) {
      const rect = row.getBoundingClientRect();
      if (rect.top >= bounds.top && rect.bottom <= bounds.bottom) {
        return row.getAttribute('data-sidebar-virtual-row');
      }
    }
    return null;
  });
  if (!chatId) throw new Error('The sidebar has no fully visible chat row.');
  return chatId;
}

test('manual order survives chat refresh and a pending unified list refresh in a mixed sidebar', async () => {
  await withChromiumFixture('workflow-sidebar-manual-order', async ({ page, integration, assertNoBrowserErrors }, phase) => {
    await page.addInitScript(seedLocalSettings, { sidebarSortMode: 'manual', sidebarNestDelegatedChats: false });
    const requests = trackListRequests(page);
    const { client } = integration;
    const first = await seedChat(integration, 'Synthetic first chat');
    const { runId } = await launchInstantRun(integration, 'Synthetic manual ordering');
    await client.reorderChat({ chatId: first, placement: { kind: 'boundary', boundary: 'bottom' } });
    expect((await client.listChats()).sidebarOrder).toEqual([runId, first]);
    const sidebar = await openSidebar(page, integration, `/chat/${first}`);
    const order = () => sidebar.locator('[data-sidebar-virtual-row]').evaluateAll(rows =>
      rows.map(row => row.getAttribute('data-sidebar-virtual-row')),
    );
    await browserExpect.poll(order).toEqual([runId, first]);

    phase('refreshing manual order after another client creates and reorders chats');
    const added = await seedChat(integration, 'Synthetic new chat');
    await browserExpect.poll(order).toEqual([added, runId, first]);
    await client.reorderChat({ chatId: first, placement: { kind: 'boundary', boundary: 'top' } });
    await browserExpect.poll(order).toEqual([first, added, runId]);

    phase('keeping the dragged chat below the run while the unified list refresh is pending');
    const release = new Deferred<void>();
    await page.route(isChatListPath, async route => {
      await release.promise;
      await route.continue();
    });
    try {
      const source = chatRow(sidebar, first);
      const target = chatRow(sidebar, runId);
      await source.hover();
      const box = await target.boundingBox();
      if (!box) throw new Error('Missing workflow row geometry');
      await page.mouse.down();
      await page.mouse.move(box.x + box.width / 2, box.y + box.height * 0.8, { steps: 12 });
      const slot = sidebar.locator('[data-sidebar-drop-slot="target"]');
      await browserExpect(slot).toBeVisible();
      await browserExpect(sidebar.locator('[data-sidebar-drop-slot]')).toHaveCount(1);
      const [write, refresh] = await Promise.all([
        page.waitForResponse(reply => new URL(reply.url()).pathname === '/api/v1/chats/reorder'),
        page.waitForRequest(request => isChatListRequest(request)),
        page.mouse.up(),
      ]);
      expect(await write.json()).toMatchObject({ success: true, changed: true, chatId: first });
      await settleFrames(page);
      expect(await order()).toEqual([added, runId, first]);
      const [reply] = await Promise.all([
        page.waitForResponse(response => response.request() === refresh),
        release.resolve(),
      ]);
      expect(reply.ok()).toBe(true);
      await reply.finished();
      await settleFrames(page);
      expect(await order()).toEqual([added, runId, first]);
      expect((await client.listChats()).sidebarOrder).toEqual([added, runId, first]);
    } finally {
      release.resolve();
      await page.unroute(isChatListPath);
    }

    phase('applying an external pin and unpin after the drag settles');
    await client.togglePinned(runId);
    await browserExpect(chatRow(sidebar, runId)).toHaveAttribute('data-sidebar-virtual-list-row', 'pinned');
    await expectRunStateBadge(chatRow(sidebar, runId), 'Pinned');
    await browserExpect.poll(order).toEqual([runId, added, first]);
    await client.togglePinned(runId);
    await browserExpect(chatRow(sidebar, runId)).toHaveAttribute('data-sidebar-virtual-list-row', 'normal');
    await expectRunStateBadge(chatRow(sidebar, runId), null);
    const current = await client.listChats();
    await browserExpect.poll(order).toEqual(current.sidebarOrder);
    expect(requests.chatList()).toBeGreaterThan(0);
    expect(requests.removedSidebar()).toBe(0);
    assertNoBrowserErrors();
  });
}, 180_000);

test('sidebar mixed chats and workflow runs filter, navigate, and keep chat operations off runs', async () => {
  await withChromiumFixture('workflow-sidebar-mixed', async ({ page, integration, assertNoBrowserErrors }, phase) => {
    await page.addInitScript(seedLocalSettings, {
      collapseDelegatedChatsByDefault: false,
      sidebarHideIdleDelegatedChats: false,
    });
    phase('seeding chats and workflow runs');
    const chatAlpha = await seedChat(integration, 'Synthetic Release Chat');
    const chatBeta = await seedChat(integration, 'Synthetic Beta Chat');
    const doneRun = await launchInstantRun(integration, 'Synthetic Release Check');
    const decisionRun = await launchDecisionRun(integration, 'Synthetic Decision Gate');
    const linked = await launchAgentRun(integration, 'Synthetic Linked Run', 'Synthetic linked workflow prompt');
    await integration.client.updateSessionName(linked.chatId, 'Synthetic Linked Chat');
    const pinned = await launchAgentRun(integration, 'Synthetic Pinned Run', 'Synthetic pinned workflow prompt');
    await integration.client.updateSessionName(pinned.chatId, 'Synthetic Pinned Chat');
    await integration.client.togglePinned(pinned.chatId);

    phase('rendering mixed rows');
    const sidebar = await openSidebar(page, integration, `/chat/${chatAlpha}`);
    await browserExpect(sidebar.getByRole('group', { name: 'Sidebar filter', exact: true })).toHaveCount(0);
    await browserExpect(chatRow(sidebar, chatAlpha)).toBeVisible();
    await browserExpect(chatRow(sidebar, chatBeta)).toBeVisible();
    await browserExpect(workflowRow(sidebar, doneRun.runId)).toBeVisible();
    await browserExpect(workflowRow(sidebar, decisionRun.runId)).toBeVisible();
    await browserExpect(workflowRow(sidebar, linked.run.runId)).toBeVisible();
    await browserExpect(workflowRow(sidebar, pinned.run.runId)).toBeVisible();
    const decisionAttention = workflowRow(sidebar, decisionRun.runId).locator(
      '[data-sidebar-workflow-attention="awaitingDecision"]',
    );
    await browserExpect(decisionAttention).toContainText('1 awaiting decision');
    await browserExpect(decisionAttention.locator('svg')).toHaveCount(1);
    await browserExpect(decisionAttention.locator('.sr-only')).toHaveCount(1);
    const chatTimestamp = chatRow(sidebar, chatAlpha).locator('[data-slot="sidebar-chat-timestamp-badge"]');
    const shown = (locator: Locator) => locator.evaluate(node =>
      node.checkVisibility({ opacityProperty: true, visibilityProperty: true }),
    );
    const rightEdge = (locator: Locator) => locator.evaluate(node => node.getBoundingClientRect().right);
    await page.mouse.move(0, 0);
    await browserExpect.poll(() => Promise.all([shown(decisionAttention), shown(chatTimestamp)])).toEqual([true, true]);
    await browserExpect.poll(async () =>
      Math.abs(await rightEdge(decisionAttention) - await rightEdge(chatTimestamp)),
    ).toBeLessThanOrEqual(2);
    const doneButton = workflowRow(sidebar, doneRun.runId).locator(
      `[data-sidebar-workflow-run="${doneRun.runId}"]`,
    );
    await browserExpect(doneButton).toHaveAccessibleName(/Completed/);
    await browserExpect(doneButton).toHaveAccessibleName(/Manual/);
    await browserExpect(workflowRow(sidebar, doneRun.runId).locator('[data-sidebar-workflow-attention]')).toHaveCount(0);
    const doneTitle = doneButton.locator('[data-slot="sidebar-workflow-run-title"]');
    const doneTimestamp = doneButton.locator('[data-slot="sidebar-chat-timestamp-badge"]');
    await browserExpect.poll(async () => {
      const name = await doneTitle.locator(':scope > span[title]:first-child > span').first().boundingBox();
      const icon = await doneTitle.locator('svg').first().boundingBox();
      const stamp = await doneTimestamp.boundingBox();
      const chatStamp = await chatTimestamp.boundingBox();
      return Boolean(name && icon && stamp && chatStamp
        && icon.x >= name.x + name.width - 1
        && icon.x + icon.width <= stamp.x
        && Math.abs(stamp.x + stamp.width - (chatStamp.x + chatStamp.width)) <= 2);
    }).toBe(true);

    phase('checking run rows expose no chat operations');
    for (const run of [doneRun, decisionRun, linked.run, pinned.run]) {
      await expectNoChatOperations(sidebar, run.runId);
    }

    phase('pinning and unpinning a registered execution');
    const runMenu = sidebar.locator(`[data-sidebar-run-menu="${doneRun.runId}"]`);
    await workflowRow(sidebar, doneRun.runId).locator(`[data-sidebar-workflow-run="${doneRun.runId}"]`).click({ button: 'right' });
    const menu = page.getByRole('menu');
    await browserExpect(menu.getByRole('menuitem', { name: 'Pin', exact: true })).toBeVisible();
    const renameItem = menu.getByRole('menuitem', { name: 'Rename', exact: true });
    await browserExpect(renameItem).toBeVisible();
    await browserExpect(renameItem.locator('svg')).toHaveCount(1);
    await browserExpect(menu.getByRole('menuitem', { name: 'Share', exact: true })).toHaveCount(0);
    await browserExpect(menu.getByRole('menuitem', { name: 'Select', exact: true })).toHaveCount(0);
    await menu.getByRole('menuitem', { name: 'Pin', exact: true }).click();
    await browserExpect(chatRow(sidebar, doneRun.runId)).toHaveAttribute('data-sidebar-virtual-list-row', 'pinned');
    await expectRunStateBadge(chatRow(sidebar, doneRun.runId), 'Pinned');
    await browserExpect(page).toHaveURL(new RegExp(`/chat/${chatAlpha}$`));
    await runMenu.click();
    await page.getByRole('menuitem', { name: 'Unpin', exact: true }).click();
    await browserExpect(chatRow(sidebar, doneRun.runId)).toHaveAttribute('data-sidebar-virtual-list-row', 'normal');
    await expectRunStateBadge(chatRow(sidebar, doneRun.runId), null);

    phase('checking root alignment and delegated chats menu controls');
    await expectRootAlignment(sidebar, chatAlpha, doneRun.runId);
    await expectRootAlignment(sidebar, chatAlpha, linked.run.runId);
    await browserExpect(chatRow(sidebar, linked.chatId)).toBeVisible();
    await toggleRunBranch(sidebar, linked.run.runId, 'Collapse');
    await browserExpect(chatRow(sidebar, linked.chatId)).toHaveCount(0);
    await toggleRunBranch(sidebar, linked.run.runId, 'Expand');
    await browserExpect(chatRow(sidebar, linked.chatId)).toBeVisible();
    const linkedButton = workflowRow(sidebar, linked.run.runId).locator('[data-sidebar-workflow-run]');
    await linkedButton.press('ArrowLeft');
    await browserExpect(chatRow(sidebar, linked.chatId)).toHaveCount(0);
    await linkedButton.press('ArrowRight');
    await browserExpect(chatRow(sidebar, linked.chatId)).toBeVisible();

    for (const chatId of [chatAlpha, chatBeta, linked.chatId, pinned.chatId]) {
      await browserExpect(chatRow(sidebar, chatId)).toBeVisible();
    }
    await browserExpect(workflowRow(sidebar, linked.run.runId)).toBeVisible();
    await browserExpect(workflowRow(sidebar, pinned.run.runId)).toBeVisible();
    await browserExpect(chatRow(sidebar, pinned.chatId)).toHaveCount(1);

    await browserExpect(workflowRow(sidebar, doneRun.runId)).toBeVisible();

    phase('checking chat, run and jump navigation');
    await chatRow(sidebar, chatBeta).locator('[data-slot="chat-summary-header"]').click();
    await browserExpect(page).toHaveURL(new RegExp(`/chat/${chatBeta}$`));
    await browserExpect(chatRow(sidebar, chatBeta).locator('[aria-current="page"]')).toHaveCount(1);
    await browserExpect(page.locator('[data-composer] textarea')).toBeVisible();
    await workflowRow(sidebar, linked.run.runId).locator(`[data-sidebar-workflow-run="${linked.run.runId}"]`).click();
    await browserExpect(runSurface(page, `workflow-run:${linked.run.runId}`)).toBeVisible();
    await browserExpect(workflowRow(sidebar, linked.run.runId)).toHaveAttribute('data-sidebar-workflow-selected', 'true');
    await browserExpect(page).toHaveURL(`${integration.garcon.baseUrl}${workflowRunHref(linked.run.runId)}`);
    await chatRow(sidebar, chatAlpha).locator('[data-slot="chat-summary-header"]').click();
    await browserExpect(page).toHaveURL(new RegExp(`/chat/${chatAlpha}$`));
    await chatRow(sidebar, pinned.chatId).locator('[data-slot="chat-summary-header"]').click();
    await browserExpect(page).toHaveURL(new RegExp(`/chat/${pinned.chatId}$`));
    await browserExpect(chatRow(sidebar, pinned.chatId).locator('[aria-current="page"]')).toHaveCount(1);
    await browserExpect(runSurface(page, `workflow-run:${pinned.run.runId}`)).toHaveCount(0);
    await chatRow(sidebar, linked.chatId).locator('[data-slot="chat-summary-header"]').click();
    await browserExpect(page).toHaveURL(new RegExp(`/chat/${linked.chatId}$`));
    await browserExpect(page.locator('[data-composer] textarea')).toBeVisible();

    phase('showing and copying run details opened from the run menu');
    const definitionId = doneRun.published?.definitionId;
    if (!definitionId) throw new Error('Missing published definition for the completed run');
    await page.context().grantPermissions(['clipboard-read', 'clipboard-write']);
    await runMenu.click();
    await page.getByRole('menuitem', { name: 'Details', exact: true }).click();
    const details = page.locator(`[data-sidebar-run-details="${doneRun.runId}"]`);
    await browserExpect(details).toBeVisible();
    await browserExpect(details.getByRole('region', { name: 'Run ID', exact: true })).toHaveText(doneRun.runId);
    await browserExpect(details.getByRole('region', { name: 'Definition ID', exact: true })).toHaveText(definitionId);
    const runIdField = details.locator(`[data-sidebar-run-details-id="${doneRun.runId}"]`);
    await runIdField.getByRole('button', { name: 'Copy to clipboard', exact: true }).click();
    await browserExpect(runIdField.locator('.lucide-check')).toBeVisible();
    expect(await page.evaluate(() => navigator.clipboard.readText())).toBe(doneRun.runId);
    await page.keyboard.press('Escape');
    await browserExpect(details).toHaveCount(0);
    await browserExpect(runMenu).toBeFocused();
    await browserExpect(runSurface(page, `workflow-run:${doneRun.runId}`)).toHaveCount(0);

    phase('checking direct run search and chat-only filtering');
    await applySidebarSearch(sidebar, page, 'workflow:"Synthetic Release Check"');
    await browserExpect(runSurface(page, `workflow-run:${doneRun.runId}`)).toBeVisible();
    await browserExpect(workflowRow(sidebar, doneRun.runId)).toBeVisible();
    await browserExpect(workflowRow(sidebar, decisionRun.runId)).toHaveCount(0);
    await browserExpect(workflowRow(sidebar, linked.run.runId)).toHaveCount(0);
    await clearSidebarSearch(sidebar);
    await applySidebarSearch(sidebar, page, 'Synthetic Linked Chat');
    await browserExpect(page).toHaveURL(new RegExp(`/chat/${linked.chatId}$`));
    await browserExpect(workflowRow(sidebar, linked.run.runId)).toBeVisible();
    await browserExpect(chatRow(sidebar, linked.chatId)).toBeVisible();
    await browserExpect(workflowRow(sidebar, doneRun.runId)).toHaveCount(0);
    await clearSidebarSearch(sidebar);
    await applySidebarSearch(sidebar, page, 'title:beta');
    await browserExpect(page).toHaveURL(new RegExp(`/chat/${chatBeta}$`));
    await browserExpect(sidebar.locator('[data-sidebar-workflow-key]')).toHaveCount(0);
    await browserExpect(chatRow(sidebar, chatBeta)).toBeVisible();
    await browserExpect(chatRow(sidebar, chatAlpha)).toHaveCount(0);
    await clearSidebarSearch(sidebar);
    await browserExpect(workflowRow(sidebar, doneRun.runId)).toBeVisible();

    phase('keeping Stop out of the run menu and stopping from the run surface');
    await sidebar.locator(`[data-sidebar-run-menu="${decisionRun.runId}"]`).click();
    const decisionMenu = page.getByRole('menu');
    await browserExpect(decisionMenu.getByRole('menuitem', { name: 'Stop', exact: true })).toHaveCount(0);
    for (const name of ['Pin', 'Details']) {
      const item = decisionMenu.getByRole('menuitem', { name, exact: true });
      await browserExpect(item).toBeVisible();
      expect(await item.locator('svg').count()).toBeGreaterThan(0);
    }
    await page.keyboard.press('Escape');
    await browserExpect(decisionMenu).toHaveCount(0);
    await workflowRow(sidebar, decisionRun.runId).locator(`[data-sidebar-workflow-run="${decisionRun.runId}"]`).click();
    const decisionSurface = runSurface(page, `workflow-run:${decisionRun.runId}`);
    await decisionSurface.locator('[data-workflow-stop]').click();
    const stopDialog = page.getByRole('dialog', { name: 'Stop this run?' });
    const [stopReply] = await Promise.all([
      page.waitForResponse(
        response => new URL(response.url()).pathname === `${BASE}/runs/stop` && response.request().method() === 'POST',
      ),
      stopDialog.getByRole('button', { name: 'Stop', exact: true }).click(),
    ]);
    expect(stopReply.ok()).toBe(true);

    await browserExpect(
      workflowRow(sidebar, decisionRun.runId).locator(
        `[data-sidebar-workflow-run="${decisionRun.runId}"]`,
      ),
    ).toHaveAccessibleName(/Stopped/);
    await browserExpect(
      workflowRow(sidebar, decisionRun.runId).locator('[data-sidebar-workflow-attention="awaitingDecision"]'),
    ).toHaveCount(0);
    await expectNoChatOperations(sidebar, decisionRun.runId);
    assertNoBrowserErrors();
  });
}, 180_000);

test('a filtered workflow run expands on the first toggle and stays expanded on reload', async () => {
  await withChromiumFixture('workflow-sidebar-collapse-default', async ({ page, integration, assertNoBrowserErrors }) => {
    await page.addInitScript(seedLocalSettings, {
      sidebarNestDelegatedChats: true,
      sidebarHideIdleDelegatedChats: true,
    });
    const { run, chatId } = await launchAgentRun(integration, 'Synthetic Collapsed Run', 'Synthetic child prompt');
    const sidebar = await openSidebar(page, integration, `/chat/${chatId}`);
    const branch = workflowRow(sidebar, run.runId).locator('[data-sidebar-workflow-run]');
    await browserExpect(branch).toHaveAttribute('aria-expanded', 'false');
    await browserExpect(chatRow(sidebar, chatId)).toHaveCount(0);
    await toggleRunBranch(sidebar, run.runId, 'Expand');
    await browserExpect(branch).toHaveAttribute('aria-expanded', 'true');
    await browserExpect(chatRow(sidebar, chatId)).toBeVisible();
    await page.reload();
    await browserExpect(branch).toHaveAttribute('aria-expanded', 'true');
    await browserExpect(chatRow(sidebar, chatId)).toBeVisible();
    assertNoBrowserErrors();
  });
}, 180_000);

test('default idle visibility hides settled workflow child chats until selected', async () => {
  await withChromiumFixture('workflow-sidebar-idle-child', async ({ page, integration, assertNoBrowserErrors }, phase) => {
    await page.addInitScript(seedLocalSettings, { collapseDelegatedChatsByDefault: false });
    const hostChatId = await seedChat(integration, 'Synthetic Idle Host Chat');
    const { run, chatId: childChatId } = await launchAgentRun(
      integration,
      'Synthetic Idle Child Run',
      'Synthetic idle child prompt',
    );
    await integration.client.updateSessionName(childChatId, 'Synthetic Settled Workflow Child');

    phase('hiding a settled idle workflow child by default');
    const sidebar = await openSidebar(page, integration, `/chat/${hostChatId}`);
    await browserExpect(workflowRow(sidebar, run.runId)).toBeVisible();
    await browserExpect(chatRow(sidebar, childChatId)).toHaveCount(0);

    phase('revealing via search and keeping the selected child after search clears');
    await applySidebarSearch(sidebar, page, 'Synthetic Settled Workflow Child');
    await browserExpect(chatRow(sidebar, childChatId)).toBeVisible();
    await chatRow(sidebar, childChatId).locator('[data-slot="chat-summary-header"]').click();
    await browserExpect(page).toHaveURL(new RegExp(`/chat/${childChatId}$`));
    await clearSidebarSearch(sidebar);
    await browserExpect(chatRow(sidebar, childChatId)).toBeVisible();
    await browserExpect(workflowRow(sidebar, run.runId)).toBeVisible();

    phase('hiding the child again after selecting another chat');
    await chatRow(sidebar, hostChatId).locator('[data-slot="chat-summary-header"]').click();
    await browserExpect(page).toHaveURL(new RegExp(`/chat/${hostChatId}$`));
    await browserExpect(chatRow(sidebar, childChatId)).toHaveCount(0);
    await browserExpect(workflowRow(sidebar, run.runId)).toBeVisible();
    assertNoBrowserErrors();
  });
}, 180_000);

test('sidebar refreshes from authenticated workflow invalidations across companion tabs and keeps selection and anchor stable', async () => {
  await withChromiumFixture('workflow-sidebar-invalidation', async ({ page, context, integration, assertNoBrowserErrors }, phase) => {
    await context.addInitScript(() => {
      const capture = window as typeof window & { __workflowInvalidations?: number[] };
      capture.__workflowInvalidations = [];
      const NativeWebSocket = window.WebSocket;
      class ObservedWebSocket extends NativeWebSocket {
        constructor(url: string | URL, protocols?: string | string[]) {
          super(url, protocols);
          this.addEventListener('message', (event) => {
            try {
              const data = JSON.parse(String(event.data)) as { type?: string; revision?: number };
              if (data.type === 'workflows-invalidated' && typeof data.revision === 'number') {
                capture.__workflowInvalidations!.push(data.revision);
              }
            } catch {
              return;
            }
          });
        }
      }
      Object.defineProperty(window, 'WebSocket', { value: ObservedWebSocket });
    });
    await page.addInitScript(seedLocalSettings, { sidebarChatItemLayout: 'detailed' });
    const chats: string[] = [];
    for (let index = 0; index < 12; index += 1) {
      chats.push(await seedChat(integration, `Synthetic Scroll Chat ${index}`));
    }
    const baselineRun = await launchInstantRun(integration, 'Synthetic Baseline Run');
    const pageRequests = trackListRequests(page);
    const sidebar = await openSidebar(page, integration, `/chat/${chats[0]}`);
    await browserExpect(workflowRow(sidebar, baselineRun.runId)).toBeVisible();
    await browserExpect.poll(pageRequests.chatList).toBeGreaterThan(0);
    const visibleChat = await firstFullyVisibleChatId(page);
    await expectMatchingRowHeights(sidebar, visibleChat, baselineRun.runId);
    await expectRunHeaderParity(sidebar, visibleChat, baselineRun.runId);

    phase('scrolling the sidebar and preserving the selected chat composer and anchor');
    const viewport = sidebar.locator('[data-scroll-area-viewport]');
    await viewport.evaluate((element) => {
      element.scrollTop = 160;
    });
    await settleFrames(page);
    const targetChatId = await firstFullyVisibleChatId(page);
    await chatRow(sidebar, targetChatId).locator('[data-slot="chat-summary-header"]').click();
    await browserExpect(page).toHaveURL(new RegExp(`/chat/${targetChatId}$`));
    const composer = page.locator('[data-composer] textarea').first();
    await browserExpect(composer).toBeVisible();
    await composer.click();
    const draft = 'Synthetic retained composer draft';
    await page.keyboard.type(draft);
    await browserExpect(composer).toHaveValue(draft);
    await settleFrames(page);
    const anchor = await topVisibleSidebarRow(page);
    if (!anchor) throw new Error('The sidebar has no visible anchor row.');
    const composerElement = await composer.elementHandle();
    if (!composerElement) throw new Error('The composer element is unavailable.');
    const requestsBeforeInsert = pageRequests.chatList();
    const invalidationsBefore = await page.evaluate(
      () => (window as typeof window & { __workflowInvalidations?: number[] }).__workflowInvalidations?.length ?? 0,
    );
    const insertedRun = await launchInstantRun(integration, 'Synthetic Inserted Run');
    await browserExpect.poll(pageRequests.chatList).toBeGreaterThan(requestsBeforeInsert);
    await browserExpect(workflowRow(sidebar, insertedRun.runId)).toBeVisible();
    await browserExpect.poll(() => page.evaluate(
      () => (window as typeof window & { __workflowInvalidations?: number[] }).__workflowInvalidations?.length ?? 0,
    )).toBeGreaterThan(invalidationsBefore);
    const nextAnchor = await topVisibleSidebarRow(page);
    expect(nextAnchor?.key).toBe(anchor.key);
    expect(Math.abs((nextAnchor?.offset ?? 0) - anchor.offset)).toBeLessThanOrEqual(2);
    await browserExpect(page).toHaveURL(new RegExp(`/chat/${targetChatId}$`));
    await browserExpect(chatRow(sidebar, targetChatId).locator('[aria-current="page"]')).toHaveCount(1);
    expect(await composerElement.evaluate(element => element.isConnected)).toBe(true);
    expect(await composerElement.evaluate(element => element === document.activeElement)).toBe(true);
    expect(await composer.inputValue()).toBe(draft);

    phase('checking companion tab invalidation and detail-only archive');
    const peer = await context.newPage();
    const peerRequests = trackListRequests(peer);
    await peer.goto(`${integration.garcon.baseUrl}/chat/${targetChatId}`);
    await dismissWorkflowSetup(peer);
    const peerSidebar = peer.locator('[data-workspace-chat-list]');
    await browserExpect(peerSidebar).toBeVisible();
    await browserExpect(workflowRow(peerSidebar, insertedRun.runId)).toBeVisible();
    await browserExpect.poll(peerRequests.chatList).toBeGreaterThan(0);
    const pageRequestsBefore = pageRequests.chatList();
    const peerRequestsBefore = peerRequests.chatList();
    const sharedRun = await launchInstantRun(integration, 'Synthetic Companion Run');
    await browserExpect.poll(pageRequests.chatList).toBeGreaterThan(pageRequestsBefore);
    await browserExpect.poll(peerRequests.chatList).toBeGreaterThan(peerRequestsBefore);
    await browserExpect(workflowRow(sidebar, sharedRun.runId)).toBeVisible();
    await browserExpect(workflowRow(peerSidebar, sharedRun.runId)).toBeVisible();
    await viewport.evaluate((element) => {
      element.scrollTop = 0;
    });
    await settleFrames(page);
    await workflowRow(sidebar, sharedRun.runId).locator(`[data-sidebar-workflow-run="${sharedRun.runId}"]`).click();
    const sharedSurface = runSurface(page, `workflow-run:${sharedRun.runId}`);
    await browserExpect(sharedSurface).toBeVisible();
    await browserExpect(sharedSurface.getByRole('button', { name: 'Archive', exact: true })).toBeEnabled();
    await sharedSurface.getByRole('button', { name: 'Archive', exact: true }).click();
    const archiveDialog = page.getByRole('dialog', { name: 'Archive this run?' });
    await browserExpect(archiveDialog).toBeVisible();
    const [archiveReply] = await Promise.all([
      page.waitForResponse(
        response => new URL(response.url()).pathname === `${BASE}/runs/archive` && response.request().method() === 'POST',
      ),
      archiveDialog.getByRole('button', { name: 'Archive', exact: true }).click(),
    ]);
    expect(archiveReply.ok()).toBe(true);
    await applySidebarSearch(sidebar, page, 'workflow: is:archived');
    await applySidebarSearch(peerSidebar, peer, 'workflow: is:archived');
    await browserExpect(workflowRow(sidebar, sharedRun.runId)).toBeVisible();
    await browserExpect(workflowRow(peerSidebar, sharedRun.runId)).toBeVisible();

    const archived = await integration.client.get<WorkflowRunDetail>(
      `${BASE}/runs/detail?runId=${encodeURIComponent(sharedRun.runId)}`,
    );
    expect(archived.run.archived).toBe(true);
    const remainingChats = (await integration.client.listChats()).sessions.map(session => session.id);
    for (const chatId of chats) expect(remainingChats).toContain(chatId);
    expect(remainingChats).toContain(targetChatId);
    await peer.close();
    expect(pageRequests.removedSidebar()).toBe(0);
    expect(peerRequests.removedSidebar()).toBe(0);
    assertNoBrowserErrors();
  });
}, 180_000);

test('sidebar recovers missed workflow changes after reconnect', async () => {
  await withChromiumFixture('workflow-sidebar-reconnect', async ({ page, context, integration, assertNoBrowserErrors }, phase) => {
    let firstSocket: WebSocketRoute | undefined;
    let browserSocket: BrowserWebSocket | undefined;
    let allowReconnect = true;
    let dropFirstSocketMessages = false;
    page.on('websocket', (socket) => {
      browserSocket ??= socket;
    });
    await context.routeWebSocket('**/ws?*', (socket) => {
      if (!allowReconnect) {
        socket.close({ code: 1000, reason: 'Synthetic offline interval' });
        return;
      }
      const first = firstSocket === undefined;
      firstSocket ??= socket;
      const server = socket.connectToServer();
      server.onMessage((message) => {
        if (first && dropFirstSocketMessages) return;
        socket.send(message);
      });
    });
    const chatId = await seedChat(integration, 'Synthetic Reconnect Chat');
    const initialRun = await launchInstantRun(integration, 'Synthetic Initial Run');
    const requests = trackListRequests(page);
    let offlineRequests = 0;
    page.on('request', (request) => {
      if (!allowReconnect && isChatListRequest(request)) offlineRequests += 1;
    });
    const sidebar = await openSidebar(page, integration, `/chat/${chatId}`);
    await browserExpect(workflowRow(sidebar, initialRun.runId)).toBeVisible();
    await browserExpect.poll(() => firstSocket !== undefined && browserSocket !== undefined, {
      message: 'The browser WebSocket did not connect.',
      timeout: 20_000,
    }).toBe(true);

    const composer = page.locator('[data-composer] textarea').first();
    await composer.click();
    await page.keyboard.type('Synthetic reconnect draft');
    await browserExpect(composer).toHaveValue('Synthetic reconnect draft');

    phase('dropping the socket');

    allowReconnect = false;
    dropFirstSocketMessages = true;
    const closed = new Promise<void>(resolve => browserSocket!.once('close', () => resolve()));
    firstSocket!.close({ code: 1000, reason: 'Synthetic reconnect' });
    await closed;
    const requestsBeforeMissed = requests.chatList();

    phase('creating and archiving runs while disconnected');
    const missedRun = await launchInstantRun(integration, 'Synthetic Missed Run');
    const archived = await integration.client.post<WorkflowRunResponse>(`${BASE}/runs/archive`, {
      requestId: crypto.randomUUID(),
      runId: initialRun.runId,
    });
    expect(archived.run.archived).toBe(true);
    await settleFrames(page);
    expect(offlineRequests).toBe(0);
    await browserExpect(workflowRow(sidebar, missedRun.runId)).toHaveCount(0);

    phase('reconnecting and refreshing the unified list');
    allowReconnect = true;
    await browserExpect.poll(requests.chatList, { timeout: 20_000 }).toBeGreaterThan(requestsBeforeMissed);
    await browserExpect(workflowRow(sidebar, missedRun.runId)).toBeVisible({ timeout: 20_000 });
    await browserExpect(chatRow(sidebar, initialRun.runId)).toHaveAttribute('data-sidebar-virtual-list-row', 'archived');
    await expectRunStateBadge(chatRow(sidebar, initialRun.runId), 'Archived');

    await browserExpect(page).toHaveURL(new RegExp(`/chat/${chatId}$`));
    await browserExpect(composer).toHaveValue('Synthetic reconnect draft');
    await browserExpect(chatRow(sidebar, chatId).locator('[aria-current="page"]')).toHaveCount(1);
    expect(requests.removedSidebar()).toBe(0);
    assertNoBrowserErrors();
  });
}, 180_000);

test('sidebar keeps workflow-linked delegated chats with their real branches', async () => {
  await withChromiumFixture('workflow-sidebar-delegation', async ({ page, integration, assertNoBrowserErrors }, phase) => {
    await page.addInitScript(seedLocalSettings, {
      sidebarNestDelegatedChats: true,
      collapseDelegatedChatsByDefault: false,
      sidebarHideIdleDelegatedChats: false,
      sidebarChatItemLayout: 'single-line',
    });
    const delegated = await launchAgentRun(
      integration,
      'Synthetic Delegated Run',
      'Synthetic delegated parent prompt',
    );
    await integration.client.updateSessionName(delegated.chatId, 'Synthetic Run Parent');
    const runChild = await seedChat(integration, 'Synthetic Run Child');
    await integration.client.put('/api/v1/chats/parent', {
      chatId: runChild,
      parentChatId: delegated.chatId,
    });
    const childLinked = await launchAgentRun(
      integration,
      'Synthetic Child Linked Run',
      'Synthetic child linked prompt',
    );
    await integration.client.updateSessionName(childLinked.chatId, 'Synthetic Linked Child');
    const otherRoot = await seedChat(integration, 'Synthetic Other Root');
    await integration.client.put('/api/v1/chats/parent', {
      chatId: childLinked.chatId,
      parentChatId: otherRoot,
    });

    phase('rendering claimed root with its delegated subtree');
    const sidebar = await openSidebar(page, integration, `/chat/${otherRoot}`);
    const delegatedKey = `workflow:run:${delegated.run.runId}`;
    const parentKey = `chat:${delegated.chatId}`;
    const childKey = `chat:${runChild}`;
    await browserExpect(workflowRow(sidebar, delegated.run.runId)).toBeVisible();

    await expectMatchingRowHeights(sidebar, otherRoot, delegated.run.runId);
    await expectRunHeaderParity(sidebar, otherRoot, delegated.run.runId);
    await browserExpect(chatRow(sidebar, delegated.chatId)).toBeVisible();
    await browserExpect(chatRow(sidebar, runChild)).toBeVisible();
    expect(await sidebarRowDepth(sidebar, delegatedKey)).toBe(0);
    expect(await sidebarRowDepth(sidebar, parentKey)).toBe(1);
    expect(await sidebarRowDepth(sidebar, childKey)).toBe(2);
    const order = await sidebarRowOrder(sidebar);
    expect(order.indexOf(delegatedKey)).toBeGreaterThanOrEqual(0);
    expect(order.indexOf(parentKey)).toBeGreaterThan(order.indexOf(delegatedKey));
    expect(order.indexOf(childKey)).toBeGreaterThan(order.indexOf(parentKey));
    await browserExpect(chatRow(sidebar, delegated.chatId)).toHaveCount(1);
    await browserExpect(chatRow(sidebar, runChild)).toHaveCount(1);

    phase('collapsing and restoring the workflow subtree');
    await toggleRunBranch(sidebar, delegated.run.runId, 'Collapse');
    await browserExpect(chatRow(sidebar, delegated.chatId)).toHaveCount(0);
    await browserExpect(chatRow(sidebar, runChild)).toHaveCount(0);
    await browserExpect(chatRow(sidebar, otherRoot)).toBeVisible();
    await toggleRunBranch(sidebar, delegated.run.runId, 'Expand');
    await browserExpect(chatRow(sidebar, delegated.chatId)).toBeVisible();
    await browserExpect(chatRow(sidebar, runChild)).toBeVisible();
    expect(await sidebarRowDepth(sidebar, parentKey)).toBe(1);
    expect(await sidebarRowDepth(sidebar, childKey)).toBe(2);

    phase('keeping a delegated linked chat under its real parent with a jump link');
    const otherRootKey = `chat:${otherRoot}`;
    const linkedChildKey = `chat:${childLinked.chatId}`;
    expect(await sidebarRowDepth(sidebar, otherRootKey)).toBe(0);
    expect(await sidebarRowDepth(sidebar, linkedChildKey)).toBe(1);
    await browserExpect(chatRow(sidebar, childLinked.chatId)).toHaveCount(1);
    const jump = workflowRow(sidebar, childLinked.run.runId).locator(
      `[data-sidebar-workflow-jump-chat="${childLinked.chatId}"]`,
    );
    await browserExpect(jump).toBeVisible();
    await jump.click();
    await browserExpect(page).toHaveURL(new RegExp(`/chat/${childLinked.chatId}$`));
    await browserExpect(chatRow(sidebar, childLinked.chatId).locator('[aria-current="page"]')).toHaveCount(1);
    await browserExpect(chatRow(sidebar, otherRoot)).toBeVisible();

    await browserExpect(workflowRow(sidebar, delegated.run.runId)).toBeVisible();
    await browserExpect(workflowRow(sidebar, childLinked.run.runId)).toBeVisible();
    assertNoBrowserErrors();
  });
}, 180_000);

test('sidebar workflow rows stay usable in compact and mobile layouts', async () => {
  await withChromiumFixture('workflow-sidebar-compact-mobile', async ({ page, integration, assertNoBrowserErrors }, phase) => {
    await page.addInitScript(seedLocalSettings, {
      sidebarChatItemLayout: 'compact',
      collapseDelegatedChatsByDefault: false,
      sidebarHideIdleDelegatedChats: false,
    });
    const chatId = await seedChat(integration, 'Synthetic Compact Chat');
    const doneRun = await launchInstantRun(integration, 'Synthetic Compact Completed');
    const linked = await launchAgentRun(integration, 'Synthetic Compact Linked', 'Synthetic compact prompt');
    await integration.client.updateSessionName(linked.chatId, 'Synthetic Compact Linked Chat');

    phase('checking compact desktop geometry and metadata');
    await page.setViewportSize({ width: 1440, height: 900 });
    const sidebar = await openSidebar(page, integration, `/chat/${chatId}`);
    const compactRun = workflowRow(sidebar, doneRun.runId);
    await browserExpect(compactRun).toBeVisible();
    await browserExpect(
      compactRun.locator('[data-slot="sidebar-workflow-run-meta"] [data-sidebar-workflow-status="completed"]'),
    ).toHaveText('Completed');
    await browserExpect(
      compactRun.locator('[data-slot="sidebar-workflow-run-meta"] [data-sidebar-workflow-origin="manual"]'),
    ).toHaveText('Manual');
    await browserExpect(chatRow(sidebar, chatId).locator('[data-slot="sidebar-chat-summary"]')).toHaveAttribute(
      'data-layout',
      'compact',
    );
    await expectMatchingRowHeights(sidebar, chatId, doneRun.runId);
    await expectDesktopMenuHover(sidebar, doneRun.runId);
    await expectDesktopMenuHover(sidebar, linked.run.runId);
    const compactButton = compactRun.locator(`[data-sidebar-workflow-run="${doneRun.runId}"]`);
    const compactTrigger = sidebar.locator(`[data-sidebar-run-menu="${doneRun.runId}"]`);
    const triggerShown = () => compactTrigger.evaluate(node =>
      node.checkVisibility({ opacityProperty: true, visibilityProperty: true }),
    );
    const compactMenu = page.getByRole('menu');
    await compactRun.hover();
    await browserExpect.poll(triggerShown).toBe(true);
    await page.mouse.move(0, 0);
    await browserExpect.poll(triggerShown).toBe(false);
    await compactButton.click({ button: 'right' });
    await browserExpect(compactMenu).toBeVisible();
    await page.keyboard.press('Escape');
    await browserExpect(compactMenu).toHaveCount(0);
    await browserExpect(compactButton).toBeFocused();
    await compactButton.click();
    await browserExpect(compactButton).toHaveAttribute('aria-current', 'page');
    await page.mouse.move(0, 0);
    await browserExpect.poll(() => Promise.all([
      compactRun.locator('[data-slot="sidebar-chat-timestamp-badge"]').evaluate(node =>
        node.checkVisibility({ opacityProperty: true, visibilityProperty: true }),
      ),
      compactTrigger.evaluate(node =>
        node.checkVisibility({ opacityProperty: true, visibilityProperty: true }),
      ),
    ])).toEqual([true, false]);
    await expectRunHeaderParity(sidebar, chatId, doneRun.runId);
    await expectRunHeaderParity(sidebar, chatId, linked.run.runId);
    await expectSingleChildBadge(sidebar, linked.run.runId);
    const compactFit = await compactRun.evaluate((element) => {
      const panel = element.closest('[data-workspace-chat-list-panel]')?.getBoundingClientRect();
      const rect = element.getBoundingClientRect();
      return {
        fits: !panel || (rect.left >= panel.left - 1 && rect.right <= panel.right + 1),
        scroll: element.scrollWidth <= element.clientWidth + 1,
      };
    });
    expect(compactFit).toEqual({ fits: true, scroll: true });

    await chatRow(sidebar, chatId).locator('[data-slot="chat-summary-header"]').click();
    await browserExpect(page).toHaveURL(new RegExp(`/chat/${chatId}$`));
    phase('checking the mobile drawer and navigation');
    await page.setViewportSize({ width: 390, height: 844 });
    await browserExpect(page.locator('.mobile-shell')).toHaveCount(1);
    await page.getByRole('button', { name: 'Menu', exact: true }).click();
    const drawer = page.getByRole('dialog', CHATS_DIALOG);
    await browserExpect(drawer).toBeVisible();
    const mobileSidebar = drawer;
    await browserExpect(mobileSidebar.getByRole('group', { name: 'Sidebar filter' })).toHaveCount(0);
    await browserExpect(workflowRow(mobileSidebar, doneRun.runId)).toBeVisible();
    await browserExpect(workflowRow(mobileSidebar, linked.run.runId)).toBeVisible();
    await expectMatchingRowHeights(mobileSidebar, chatId, doneRun.runId);
    const mobileFit = await workflowRow(mobileSidebar, doneRun.runId).evaluate((element) => {
      const panel = element.closest('[data-workspace-chat-list]')?.getBoundingClientRect();
      const rect = element.getBoundingClientRect();
      return {
        fits: !panel || (rect.left >= panel.left - 1 && rect.right <= panel.right + 1),
        scroll: element.scrollWidth <= element.clientWidth + 1,
      };
    });
    expect(mobileFit).toEqual({ fits: true, scroll: true });
    await expectRunHeaderParity(mobileSidebar, chatId, doneRun.runId);
    await expectRunHeaderParity(mobileSidebar, chatId, linked.run.runId);
    await expectSingleChildBadge(mobileSidebar, linked.run.runId);
    await page.setViewportSize({ width: 320, height: 820 });
    await expectMatchingRowHeights(mobileSidebar, chatId, linked.run.runId);
    await expectRunHeaderParity(mobileSidebar, chatId, linked.run.runId);
    await expectSingleChildBadge(mobileSidebar, linked.run.runId);
    await browserExpect(chatRow(mobileSidebar, linked.chatId)).toBeVisible();
    await toggleRunBranch(mobileSidebar, linked.run.runId, 'Collapse');
    await browserExpect(chatRow(mobileSidebar, linked.chatId)).toHaveCount(0);
    await toggleRunBranch(mobileSidebar, linked.run.runId, 'Expand');
    await browserExpect(chatRow(mobileSidebar, linked.chatId)).toBeVisible();
    await browserExpect(workflowRow(mobileSidebar, doneRun.runId)).toBeVisible();
    await browserExpect(chatRow(mobileSidebar, chatId)).toBeVisible();
    await chatRow(mobileSidebar, chatId).locator('[data-slot="chat-summary-header"]').click();
    await browserExpect(drawer).toHaveCount(0);
    await browserExpect(page).toHaveURL(new RegExp(`/chat/${chatId}$`));
    await browserExpect(page.locator('[data-composer] textarea')).toBeVisible();
    await page.getByRole('button', { name: 'Menu', exact: true }).click();
    const reopenedDrawer = page.getByRole('dialog', CHATS_DIALOG);
    await browserExpect(reopenedDrawer).toBeVisible();
    const reopenedSidebar = reopenedDrawer;
    await workflowRow(reopenedSidebar, doneRun.runId).locator(`[data-sidebar-workflow-run="${doneRun.runId}"]`).click();
    await browserExpect(reopenedDrawer).toHaveCount(0);
    await browserExpect(runSurface(page, `workflow-run:${doneRun.runId}`)).toBeVisible();
    assertNoBrowserErrors();
  });
}, 180_000);

test('mobile run right-click opens the menu at the cursor without shifting ellipsis and keeps toggle working', async () => {
  await withChromiumFixture('workflow-sidebar-mobile-context-menu', async ({ page, integration, assertNoBrowserErrors }, phase) => {
    await page.setViewportSize({ width: 390, height: 844 });
    await seedChat(integration, 'Synthetic Mobile Menu Chat');
    const { runId } = await launchInstantRun(integration, 'Synthetic Mobile Context Run');

    phase('opening the mobile Chats drawer');
    await page.goto(`${integration.garcon.baseUrl}/`);
    await dismissWorkflowSetup(page);
    await browserExpect(page.locator('.mobile-shell')).toHaveCount(1);
    await page.getByRole('button', { name: 'Menu', exact: true }).click();
    const drawer = page.getByRole('dialog', CHATS_DIALOG);
    await browserExpect(drawer).toBeVisible();
    const row = workflowRow(drawer, runId).locator(`[data-sidebar-workflow-run="${runId}"]`);
    const trigger = drawer.locator(`[data-sidebar-run-menu="${runId}"]`);
    await browserExpect(row).toBeVisible();
    await browserExpect(trigger).toBeVisible();

    phase('right-clicking away from the right-aligned ellipsis');
    const beforeTrigger = await trigger.boundingBox();
    const rowBox = await row.boundingBox();
    if (!beforeTrigger || !rowBox) throw new Error('Missing mobile run row geometry');
    const cursorX = Math.round(rowBox.x + 110);
    const cursorY = Math.round(rowBox.y + rowBox.height / 2);
    expect(cursorX).toBeLessThan(beforeTrigger.x - 20);
    await page.mouse.click(cursorX, cursorY, { button: 'right' });
    const menu = page.locator('[data-slot="dropdown-menu-content"]');
    await browserExpect(menu).toBeVisible();
    await browserExpect(menu.getByRole('menuitem', { name: 'Details', exact: true })).toBeVisible();

    phase('checking cursor anchoring and trigger stability');
    const menuBox = await menu.boundingBox();
    const afterTrigger = await trigger.boundingBox();
    if (!menuBox || !afterTrigger) throw new Error('Missing open menu or trigger geometry');
    const ellipsisCenterX = beforeTrigger.x + beforeTrigger.width / 2;
    expect(Math.abs(menuBox.x - cursorX)).toBeLessThan(40);
    expect(Math.abs(menuBox.x - cursorX)).toBeLessThan(Math.abs(menuBox.x - ellipsisCenterX));
    expect(Math.abs(afterTrigger.x - beforeTrigger.x)).toBeLessThanOrEqual(1);
    expect(Math.abs(afterTrigger.width - beforeTrigger.width)).toBeLessThanOrEqual(1);

    phase('closing with Escape and toggling via ellipsis clicks');
    await page.keyboard.press('Escape');
    await browserExpect(menu).toHaveCount(0);
    await trigger.click();
    await browserExpect(menu).toBeVisible();
    await trigger.click();
    await browserExpect(menu).toHaveCount(0);
    assertNoBrowserErrors();
  });
}, 180_000);

test('a run-only workspace scrolls through the entire history', async () => {
  await withChromiumFixture('workflow-sidebar-run-only', async ({ page, integration, assertNoBrowserErrors }, phase) => {
    const requests = trackListRequests(page);
    await page.addInitScript(seedLocalSettings, { sidebarSortMode: 'manual' });
    const source = await saveWorkflowSource(
      integration.client,
      singleFileWorkflowBundle(instantSource('Synthetic Terminal Run')),
      'Synthetic Terminal Run',
    );
    for (let index = 0; index < 51; index += 1) {
      const run = await launchWorkflow(integration, source);
      await waitForRunDetail(integration, run.runId, detail => detail.run.status === 'completed');
    }
    const snapshot = await integration.client.listChats();
    expect(snapshot.sessions).toEqual([]);
    expect(snapshot.total).toBe(0);
    expect(snapshot.workflowRuns).toHaveLength(51);
    expect(snapshot.sidebarOrder).toHaveLength(51);

    phase('opening the empty-chat workspace');
    const sidebar = await openSidebar(page, integration);
    expect(new Set(snapshot.sidebarOrder)).toEqual(new Set(snapshot.workflowRuns.map(run => run.runId)));
    for (const run of snapshot.workflowRuns) {
      expect(run.runId).toMatch(/^\d{16}$/);
      expect(run.definitionId).toBe(source.published.definitionId);
    }
    const viewport = sidebar.locator('[data-scroll-area-viewport]');
    await browserExpect(sidebar.locator('[data-sidebar-workflow-run]').first()).toBeVisible();
    const lastId = snapshot.sidebarOrder.at(-1);
    if (!lastId) throw new Error('Missing last run');
    await viewport.evaluate(element => { element.scrollTop = element.scrollHeight; });
    await browserExpect(workflowRow(sidebar, lastId)).toBeInViewport();
    await applySidebarSearch(sidebar, page, `workflow:id:${source.published.definitionId}`);
    await browserExpect(sidebar.locator('[data-sidebar-workflow-run]').first()).toBeVisible();
    expect(requests.removedSidebar()).toBe(0);
    assertNoBrowserErrors();
  });
}, 180_000);

test('sidebar keeps a persistent failure state with Retry for a failed first read and a failed refresh', async () => {
  await withChromiumFixture('workflow-sidebar-retry', async ({ page, integration, withExpectedConsoleErrors, assertNoBrowserErrors }, phase) => {
    const firstRun = await launchInstantRun(integration, 'Synthetic Retry First');
    const requests = trackListRequests(page);
    let failMode = true;
    await page.route(isChatListPath, async (route) => {
      if (!failMode) return route.continue();
      await route.fulfill({
        status: 500,
        contentType: 'application/json',
        body: JSON.stringify({ errorCode: 'INTERNAL_ERROR' }),
      });
    });
    const failedRead = () => page.waitForResponse(
      response => isChatListResponse(response) && response.status() === 500,
    );
    await withExpectedConsoleErrors(
      [
        'Failed to load resource: the server responded with a status of 500 (Internal Server Error)',
        /^\[ChatSessionsStore\] Failed to fetch chats: [\s\S]*$/,
        /^\[ChatSessionsStore\] Quiet refresh failed: [\s\S]*$/,
      ],
      async () => {
        phase('showing the failed first read instead of an empty list');
        const sidebar = await openSidebar(page, integration);
        const failure = listFailure(sidebar);
        const retry = listRetry(sidebar);
        await browserExpect(failure).toBeVisible();
        await browserExpect(sidebar.getByRole('alert')).toBeVisible();
        await browserExpect(retry).toBeVisible();
        await browserExpect(sidebar.getByText('No chats yet', { exact: true })).toHaveCount(0);
        await browserExpect(sidebar.locator('[data-sidebar-virtual-row]')).toHaveCount(0);

        phase('retrying the first read');
        failMode = false;
        const beforeFirstRetry = requests.chatList();
        await retry.click();
        await browserExpect.poll(requests.chatList).toBeGreaterThan(beforeFirstRetry);
        await browserExpect(workflowRow(sidebar, firstRun.runId)).toBeVisible();
        await browserExpect(failure).toHaveCount(0);

        phase('keeping the last good list and showing the failure after a failed refresh');
        failMode = true;
        const [, secondRun] = await Promise.all([failedRead(), launchInstantRun(integration, 'Synthetic Retry Second')]);
        await browserExpect(failure).toBeVisible();
        await browserExpect(retry).toBeVisible();
        await browserExpect(workflowRow(sidebar, firstRun.runId)).toBeVisible();
        await browserExpect(workflowRow(sidebar, secondRun.runId)).toHaveCount(0);

        phase('retrying the failed refresh from the keyboard');
        failMode = false;
        const beforeSecondRetry = requests.chatList();
        await retry.focus();
        await page.keyboard.press('Enter');
        await browserExpect.poll(requests.chatList).toBeGreaterThan(beforeSecondRetry);
        await browserExpect(workflowRow(sidebar, secondRun.runId)).toBeVisible();
        await browserExpect(workflowRow(sidebar, firstRun.runId)).toBeVisible();
        await browserExpect(failure).toHaveCount(0);
        expect(requests.removedSidebar()).toBe(0);
      },
    );
    assertNoBrowserErrors();
  });
}, 180_000);

test('sidebar shows the unavailable runs notice and keeps chats usable until runs return', async () => {
  await withChromiumFixture('workflow-sidebar-runs-unavailable', async ({ page, integration, assertNoBrowserErrors }, phase) => {
    const { executionDirs } = integration;
    const chatId = integration.newChatId();
    const started = await integration.client.startChat({
      chatId, agentId: 'shell', model: 'bash', projectPath: executionDirs.project, permissionMode: 'default',
      thinkingMode: 'none', agentSettings: { ownerId: 'shell', schemaVersion: 1, values: {} }, origin: 'interactive',
      clientRequestId: crypto.randomUUID(), clientMessageId: crypto.randomUUID(), command: "printf 'Synthetic first turn'",
    });
    await integration.client.waitForTurnTerminal(chatId, started.turnId);
    await integration.client.waitForProcessing(chatId, false);
    const run = await launchInstantRun(integration, 'Synthetic unavailable run');
    const store = join(integration.dirs.workspace, 'workflows.sqlite');
    const saved = await readFile(store);
    await integration.restartGarcon({
      beforeStart: () => writeFile(store, 'synthetic invalid workflow store', { mode: 0o600 }),
    });
    const degraded = await integration.client.listChats();
    expect(degraded.workflowRunsAvailable).toBe(false);
    expect(degraded.workflowRuns).toEqual([]);
    expect(degraded.sessions.map(chat => chat.id)).toEqual([chatId]);

    phase('listing chats beside the notice while runs are unavailable');
    const noticeText = 'Workflow runs are unavailable. A server restart may help. Chats still work.';
    const sidebar = await openSidebar(page, integration, `/chat/${chatId}`);
    await browserExpect(runsNotice(sidebar)).toBeVisible();
    await browserExpect(runsNotice(sidebar)).toHaveText(noticeText);
    await browserExpect(runsNotice(sidebar)).toHaveAttribute('role', 'status');
    await browserExpect(chatRow(sidebar, chatId)).toBeVisible();
    await browserExpect(workflowRow(sidebar, run.runId)).toHaveCount(0);

    phase('using the chat while runs are unavailable');
    const editor = page.locator('[data-composer] textarea');
    await browserExpect(editor).toBeVisible();
    const marker = 'Synthetic-usable-while-unavailable';
    await editor.fill(`printf 'Synthetic-%s' 'usable-while-unavailable'`);
    await editor.press('Enter');
    await browserExpect(page.locator('pre').filter({ hasText: marker }).last()).toBeVisible();
    await integration.client.waitForProcessing(chatId, false);
    expect((await integration.client.listChats()).workflowRunsAvailable).toBe(false);

    phase('showing the notice in the search dialog');
    await openSearch(sidebar, page, 'workflow:"Synthetic unavailable run"');
    await browserExpect(searchResults(page)).toContainText('No matching chats or workflow runs');
    await browserExpect(runsNotice(searchDialog(page))).toHaveText(noticeText);
    await page.keyboard.press('Escape');
    await browserExpect(searchDialog(page)).toHaveCount(0);

    phase('removing the notice when runs return');
    await page.goto('about:blank');
    await integration.restartGarcon({
      beforeStart: () => writeFile(store, saved, { mode: 0o600 }),
    });
    const restored = await openSidebar(page, integration, `/chat/${chatId}`);
    await browserExpect(workflowRow(restored, run.runId)).toBeVisible();
    await browserExpect(chatRow(restored, chatId)).toBeVisible();
    await browserExpect(runsNotice(restored)).toHaveCount(0);
    assertNoBrowserErrors();
  });
}, 240_000);

test('search opens a workflow run from the keyboard without an Apply row or a separate run request', async () => {
  await withChromiumFixture('workflow-sidebar-search-keyboard', async ({ page, integration, assertNoBrowserErrors }, phase) => {
    const requests = trackListRequests(page);
    const chatId = await seedChat(integration, 'Synthetic Keyboard Search Chat');
    const olderRun = await launchInstantRun(integration, 'Synthetic Keyboard Run');
    const newerRun = await launchInstantRun(integration, 'Synthetic Keyboard Second Run');

    phase('opening the highlighted run with Enter');
    const sidebar = await openSidebar(page, integration, `/chat/${chatId}`);
    await browserExpect(workflowRow(sidebar, newerRun.runId)).toBeVisible();
    await browserExpect(workflowRow(sidebar, olderRun.runId)).toBeVisible();
    let input = await openSearch(sidebar, page, 'workflow:"Synthetic Keyboard Run"');
    const results = searchResults(page);
    await browserExpect(results.getByRole('option')).toHaveCount(1);
    const onlyResult = results.getByRole('option');
    await browserExpect(onlyResult).toHaveAttribute('data-search-result-kind', 'workflow-run');
    await browserExpect(onlyResult).toHaveAttribute('data-sidebar-workflow-run', olderRun.runId);
    await browserExpect(onlyResult).toHaveAttribute('aria-selected', 'true');
    await input.press('Enter');
    await browserExpect(searchDialog(page)).toHaveCount(0);
    await browserExpect(runSurface(page, `workflow-run:${olderRun.runId}`)).toBeVisible();
    await browserExpect(workflowRow(sidebar, olderRun.runId)).toHaveAttribute('data-sidebar-workflow-selected', 'true');
    await browserExpect(sidebar.locator('[data-slot="active-search-banner"]')).toBeVisible();
    await browserExpect(workflowRow(sidebar, newerRun.runId)).toHaveCount(0);
    await browserExpect(page).toHaveURL(`${integration.garcon.baseUrl}${workflowRunHref(olderRun.runId)}`);

    phase('moving the highlight with the arrow keys before opening the run');
    await clearSidebarSearch(sidebar);
    input = await openSearch(sidebar, page, 'workflow:Synthetic Keyboard');
    const options = results.getByRole('option');
    await browserExpect(options).toHaveCount(2);
    await browserExpect(options.nth(0)).toHaveAttribute('aria-selected', 'true');
    await input.press('ArrowDown');
    await browserExpect(options.nth(1)).toHaveAttribute('aria-selected', 'true');
    await browserExpect(options.nth(0)).toHaveAttribute('aria-selected', 'false');
    const firstRun = await options.nth(0).getAttribute('data-sidebar-workflow-run');
    const highlightedRun = await options.nth(1).getAttribute('data-sidebar-workflow-run');
    expect(new Set([firstRun, highlightedRun])).toEqual(new Set([olderRun.runId, newerRun.runId]));
    await input.press('Enter');
    await browserExpect(searchDialog(page)).toHaveCount(0);
    await browserExpect(runSurface(page, `workflow-run:${highlightedRun}`)).toBeVisible();

    phase('leaving the list unfiltered when Enter finds nothing and when Escape cancels');
    await clearSidebarSearch(sidebar);
    const selectedUrl = page.url();
    input = await openSearch(sidebar, page, 'workflow:"Synthetic Missing Run"');
    await browserExpect(options).toHaveCount(0);
    await browserExpect(results).toContainText('No matching chats or workflow runs');
    await input.press('Enter');
    await browserExpect(searchDialog(page)).toBeVisible();
    await page.keyboard.press('Escape');
    await browserExpect(searchDialog(page)).toHaveCount(0);
    await browserExpect(sidebar.locator('[data-slot="active-search-banner"]')).toHaveCount(0);
    await browserExpect(workflowRow(sidebar, olderRun.runId)).toBeVisible();
    await browserExpect(workflowRow(sidebar, newerRun.runId)).toBeVisible();
    expect(page.url()).toBe(selectedUrl);
    expect(requests.chatList()).toBeGreaterThan(0);
    expect(requests.removedSidebar()).toBe(0);
    assertNoBrowserErrors();
  });
}, 180_000);

test('mobile search opens a workflow run from a real touch on the result and closes the drawer', async () => {
  await withChromiumFixture('workflow-sidebar-search-mobile', async ({ browser, integration, watchBrowserErrors, assertNoBrowserErrors }, phase) => {
    const chatId = await seedChat(integration, 'Synthetic Mobile Search Chat');
    const run = await launchInstantRun(integration, 'Synthetic Mobile Run');
    const touchContext = await browser.newContext({
      viewport: { width: 390, height: 844 }, isMobile: true, hasTouch: true, serviceWorkers: 'block',
    });
    watchBrowserErrors(touchContext);
    try {
      await authenticateChromiumContext(touchContext, integration);
      await touchContext.addInitScript(seedLocalSettings, { allowDirectChats: true });
      const page = await touchContext.newPage();
      page.setDefaultTimeout(20_000);
      page.setDefaultNavigationTimeout(20_000);
      const requests = trackListRequests(page);
      const touchedRuns = () => page.evaluate(
        () => (window as typeof window & { __touchEndTargets?: string[] }).__touchEndTargets ?? [],
      );

      phase('opening the run from a real touch on the mobile search result');
      await page.goto(`${integration.garcon.baseUrl}/chat/${chatId}`);
      await dismissWorkflowSetup(page);
      await browserExpect(page.locator('.mobile-shell')).toHaveCount(1);
      await page.getByRole('button', { name: 'Menu', exact: true }).tap();
      const drawer = page.getByRole('dialog', CHATS_DIALOG);
      await browserExpect(drawer).toBeVisible();
      await browserExpect(workflowRow(drawer, run.runId)).toBeVisible();
      await openSearch(drawer, page, 'workflow:"Synthetic Mobile Run"', activateByTouch);
      const results = searchResults(page);
      await browserExpect(results.getByRole('option')).toHaveCount(1);
      const option = results.getByRole('option');
      await browserExpect(option).toHaveAttribute('data-search-result-kind', 'workflow-run');
      await browserExpect(option).toHaveAttribute('data-sidebar-workflow-run', run.runId);
      await browserExpect(option).toContainText('Synthetic Mobile Run');
      await browserExpect(option).toBeInViewport();
      await page.evaluate(() => {
        const targets: string[] = [];
        (window as typeof window & { __touchEndTargets?: string[] }).__touchEndTargets = targets;
        document.addEventListener('touchend', (event) => {
          targets.push((event.target as Element).closest('[role="option"]')?.getAttribute('data-sidebar-workflow-run') ?? '');
        }, true);
      });
      await option.tap();
      expect(await touchedRuns()).toEqual([run.runId]);
      await browserExpect(searchDialog(page)).toHaveCount(0);
      await browserExpect(drawer).toHaveCount(0);
      await browserExpect(runSurface(page, `workflow-run:${run.runId}`)).toBeVisible();
      await browserExpect(page.locator('.mobile-shell')).toHaveCount(1);
      expect(requests.chatList()).toBeGreaterThan(0);
      expect(requests.removedSidebar()).toBe(0);
    } finally {
      await touchContext.close();
    }
    assertNoBrowserErrors();
  });
}, 180_000);

const RUN_DELETE_LABEL = 'Delete';
const RUN_DELETE_DIALOG_TITLE = 'Delete run';
const RUN_DELETE_CONFIRM_LABEL = 'Delete';

async function openRunConfirmation(
  sidebar: Locator,
  runId: string,
  action: 'Delete' | 'Archive',
): Promise<Locator> {
  const page = sidebar.page();
  await sidebar.locator(`[data-sidebar-run-menu="${runId}"]`).click();
  const menu = page.getByRole('menu');
  if (action === RUN_DELETE_LABEL) {
    const items = menu.getByRole('menuitem', { name: RUN_DELETE_LABEL, exact: true });
    await browserExpect(items).toHaveCount(1);
    await browserExpect(items.locator('svg')).toHaveCount(1);
    await browserExpect(menu.getByRole('menuitem', { name: 'Delete run', exact: true })).toHaveCount(0);
    await browserExpect(menu.getByRole('menuitem', { name: 'Delete run and child chats', exact: true })).toHaveCount(0);
  }
  await menu.getByRole('menuitem', { name: action, exact: true }).click();
  const dialog = page.getByRole('dialog', {
    name: action === RUN_DELETE_LABEL ? RUN_DELETE_DIALOG_TITLE : action,
    exact: true,
  });
  await browserExpect(dialog).toBeVisible();
  if (action === RUN_DELETE_LABEL) {
    await browserExpect(dialog.getByText(/Child chats will remain as independent chats/)).toHaveCount(0);
  }
  return dialog;
}

async function confirmRunAction(dialog: Locator, endpoint: 'delete' | 'archive'): Promise<Request> {
  const [reply] = await Promise.all([
    dialog.page().waitForResponse(response =>
      new URL(response.url()).pathname === `${BASE}/runs/${endpoint}` && response.request().method() === 'POST',
    ),
    dialog.getByRole('button', { name: endpoint === 'delete' ? RUN_DELETE_CONFIRM_LABEL : 'Archive', exact: true }).click(),
  ]);
  expect(reply.ok()).toBe(true);
  await browserExpect(dialog).toHaveCount(0);
  return reply.request();
}

test('renaming a run from its menu refreshes sidebar and open heading without renaming definition or chat', async () => {
  await withChromiumFixture('workflow-sidebar-rename-run', async ({ page, integration, assertNoBrowserErrors }, phase) => {
    const originalName = 'Synthetic Run Before Rename';
    const newName = 'Synthetic Run After Rename';
    const chatTitle = 'Synthetic Linked Chat Keeps Name';
    const { run, chatId } = await launchAgentRun(integration, originalName, 'Synthetic rename prompt');
    await page.addInitScript(seedLocalSettings, {
      sidebarHideIdleDelegatedChats: false,
      sidebarIdleDelegateVisibility: 'all',
      collapseDelegatedChatsByDefault: false,
    });
    const { runId } = run;
    await integration.client.updateSessionName(chatId, chatTitle);
    const definitionId = run.published?.definitionId;
    if (!definitionId) throw new Error('Missing published definition for run rename test');

    phase('opening the run and its sidebar menu Rename dialog');
    const sidebar = await openSidebar(page, integration, `/chat/${chatId}`);
    await browserExpect(workflowRow(sidebar, runId)).toBeVisible();
    await workflowRow(sidebar, runId).locator(`[data-sidebar-workflow-run="${runId}"]`).click();
    const surface = runSurface(page, `workflow-run:${runId}`);
    await browserExpect(surface).toBeVisible();
    await browserExpect(surface.getByRole('heading', { name: originalName, exact: true })).toBeVisible();
    const runTitle = workflowRow(sidebar, runId).locator('[data-slot="sidebar-workflow-run-title"]');
    await browserExpect(runTitle).toContainText(originalName);

    phase('checking keyboard rename, Escape cancel, and guarded delete shortcuts on an open run');
    await surface.getByRole('heading', { name: originalName, exact: true }).click();
    await page.keyboard.press('Control+r');
    const shortcutDialog = page.getByRole('dialog', { name: 'Rename run', exact: true });
    await browserExpect(shortcutDialog).toHaveCount(1);
    await browserExpect(shortcutDialog).toBeVisible();
    const shortcutInput = shortcutDialog.getByRole('textbox', { name: 'Rename run', exact: true });
    await browserExpect(shortcutInput).toHaveValue(originalName);
    expect(await shortcutInput.evaluate(element =>
      element instanceof HTMLInputElement
      && element.selectionStart === 0
      && element.selectionEnd === element.value.length,
    )).toBe(true);
    await page.keyboard.press('Escape');
    await browserExpect(shortcutDialog).toHaveCount(0);
    await browserExpect(runTitle).toContainText(originalName);

    let deleteRequests = 0;
    const countDeletes = (request: Request) => {
      const pathname = new URL(request.url()).pathname;
      if (pathname.startsWith('/api/v1/') && pathname.endsWith('/delete')) deleteRequests += 1;
    };
    page.on('request', countDeletes);
    await page.keyboard.press('Control+Shift+D');
    await settleFrames(page);
    await browserExpect(page.getByRole('dialog', { name: /delete/i })).toHaveCount(0);
    expect(deleteRequests).toBe(0);
    expect((await integration.client.listChats()).sessions.map(chat => chat.id)).toContain(chatId);
    await browserExpect(workflowRow(sidebar, runId)).toBeVisible();
    await browserExpect(page).toHaveURL(`${integration.garcon.baseUrl}${workflowRunHref(runId)}`);

    phase('checking sidebar-focused Ctrl+R and Ctrl+Shift+D after ellipsis menu Escape');
    const menuTrigger = sidebar.locator(`[data-sidebar-run-menu="${runId}"]`);
    const ellipsisMenu = page.getByRole('menu');
    await browserExpect(menuTrigger).toBeVisible();
    await menuTrigger.click();
    await browserExpect(ellipsisMenu).toBeVisible();
    await page.keyboard.press('Escape');
    await browserExpect(ellipsisMenu).toHaveCount(0);
    await browserExpect(menuTrigger).toBeFocused();

    await page.keyboard.press('Control+r');
    const sidebarShortcutDialog = page.getByRole('dialog', { name: 'Rename run', exact: true });
    await browserExpect(sidebarShortcutDialog).toBeVisible();
    await browserExpect(sidebarShortcutDialog.getByRole('textbox', { name: 'Rename run', exact: true }))
      .toHaveValue(originalName);
    await page.keyboard.press('Escape');
    await browserExpect(sidebarShortcutDialog).toHaveCount(0);

    await menuTrigger.click();
    await browserExpect(ellipsisMenu).toBeVisible();
    await page.keyboard.press('Escape');
    await browserExpect(ellipsisMenu).toHaveCount(0);
    await browserExpect(menuTrigger).toBeFocused();
    await page.keyboard.press('Control+Shift+D');
    await settleFrames(page);
    await browserExpect(page.getByRole('dialog', { name: /delete/i })).toHaveCount(0);
    expect(deleteRequests).toBe(0);
    expect((await integration.client.listChats()).sessions.map(chat => chat.id)).toContain(chatId);
    await browserExpect(workflowRow(sidebar, runId)).toBeVisible();
    await browserExpect(runTitle).toContainText(originalName);
    await browserExpect(page).toHaveURL(`${integration.garcon.baseUrl}${workflowRunHref(runId)}`);
    page.off('request', countDeletes);

    await browserExpect(menuTrigger).toBeVisible();
    await menuTrigger.click();
    await page.getByRole('menuitem', { name: 'Rename', exact: true }).click();
    const dialog = page.getByRole('dialog', { name: 'Rename run', exact: true });
    await browserExpect(dialog).toBeVisible();
    const input = dialog.getByRole('textbox', { name: 'Rename run', exact: true });
    await browserExpect(input).toBeVisible();
    await input.fill(newName);

    phase('submitting rename and checking request and response contract');
    const [reply] = await Promise.all([
      page.waitForResponse(response =>
        new URL(response.url()).pathname === `${BASE}/runs/rename` && response.request().method() === 'POST',
      ),
      dialog.getByRole('button', { name: 'Save', exact: true }).click(),
    ]);
    expect(reply.ok()).toBe(true);
    expect(reply.request().postDataJSON()).toEqual({
      requestId: expect.any(String), runId, name: newName,
    });
    expect((await reply.json()).run).toMatchObject({ runId, name: newName });
    await browserExpect(dialog).toBeHidden();

    phase('verifying live sidebar and open run heading refresh');
    await browserExpect(runTitle).toContainText(newName);
    await browserExpect(runTitle).not.toContainText(originalName);
    await browserExpect(menuTrigger).toHaveAttribute('aria-label', `Actions for ${newName}`);
    await browserExpect(surface).toBeVisible();
    await browserExpect(surface.getByRole('heading', { name: newName, exact: true })).toBeVisible();

    phase('verifying persistence on reload and independent definition and chat titles');
    await page.reload();
    await dismissWorkflowSetup(page);
    await browserExpect(sidebar).toBeVisible();
    await browserExpect(runTitle).toContainText(newName);
    await browserExpect(menuTrigger).toHaveAttribute('aria-label', `Actions for ${newName}`);
    const detail = await integration.client.get<WorkflowRunDetail>(
      `${BASE}/runs/detail?runId=${encodeURIComponent(runId)}`,
    );
    expect(detail.run.name).toBe(newName);
    const definitionDetail = await integration.client.get<{ definition: WorkflowDefinition }>(
      `${BASE}/definitions/detail?id=${definitionId}`,
    );
    expect(definitionDetail.definition.name).toBe(originalName);
    expect((await integration.client.getChatSnapshot(chatId)).chat.title).toBe(chatTitle);
    await browserExpect(chatRow(sidebar, chatId)).toContainText(chatTitle);
    assertNoBrowserErrors();
  });
}, 180_000);

test('deleting a leaf run confirms once and preserves unrelated chats', async () => {
  await withChromiumFixture('workflow-sidebar-delete-run', async ({ page, integration, assertNoBrowserErrors }) => {
    const { runId } = await launchInstantRun(integration, 'Synthetic leaf run');
    const chatId = await seedChat(integration, 'Synthetic unrelated chat');
    const sidebar = await openSidebar(page, integration, `/chat/${chatId}`);
    await browserExpect(workflowRow(sidebar, runId)).toBeVisible();
    while (await page.locator('[data-workspace-window-id]').count() > 1) {
      const before = await page.locator('[data-workspace-window-id]').count();
      await page.getByRole('button', { name: 'Close window', exact: true }).and(page.locator(':enabled')).first().click();
      await browserExpect.poll(() => page.locator('[data-workspace-window-id]').count()).toBe(before - 1);
    }
    const surface = runSurface(page, `workflow-run:${runId}`);
    await workflowRow(sidebar, runId).locator(`[data-sidebar-workflow-run="${runId}"]`).click();
    await browserExpect(surface).toBeVisible();
    await browserExpect(page).toHaveURL(`${integration.garcon.baseUrl}${workflowRunHref(runId)}`);
    await browserExpect(page.locator(`[data-conversation-panel-chat-id="${chatId}"]`)).toHaveCount(0);

    let deleteRequests = 0;
    page.on('request', request => {
      if (new URL(request.url()).pathname === `${BASE}/runs/delete` && request.method() === 'POST') deleteRequests += 1;
    });

    const cancelled = await openRunConfirmation(sidebar, runId, RUN_DELETE_LABEL);
    await cancelled.getByRole('button', { name: 'Cancel', exact: true }).click();
    await browserExpect(cancelled).toHaveCount(0);
    await browserExpect(surface).toBeVisible();
    await browserExpect(workflowRow(sidebar, runId)).toBeVisible();
    await browserExpect(chatRow(sidebar, chatId)).toBeVisible();
    expect(deleteRequests).toBe(0);

    const dialog = await openRunConfirmation(sidebar, runId, RUN_DELETE_LABEL);
    const request = await confirmRunAction(dialog, 'delete');
    expect(request.postDataJSON()).toEqual({ requestId: expect.any(String), runId, expectedChildChatIds: [] });
    expect(deleteRequests).toBe(1);
    await browserExpect(workflowRow(sidebar, runId)).toHaveCount(0);
    await browserExpect(surface).toHaveCount(0);
    await browserExpect(page).not.toHaveURL(new RegExp(`workflowRun=${runId}`));
    await browserExpect(page.getByText('This workflow run is unavailable.')).toHaveCount(0);
    await browserExpect(chatRow(sidebar, chatId)).toBeVisible();
    await page.reload();
    await dismissWorkflowSetup(page);
    await browserExpect(sidebar).toBeVisible();
    await browserExpect(workflowRow(sidebar, runId)).toHaveCount(0);
    await browserExpect(surface).toHaveCount(0);
    await browserExpect(page).not.toHaveURL(new RegExp(`workflowRun=${runId}`));
    await browserExpect(page.getByText('This workflow run is unavailable.')).toHaveCount(0);
    await browserExpect(chatRow(sidebar, chatId)).toBeVisible();
    const snapshot = await integration.client.listChats();
    expect(snapshot.workflowRuns.map(run => run.runId)).not.toContain(runId);
    expect(snapshot.sessions.map(chat => chat.id)).toEqual([chatId]);
    assertNoBrowserErrors();
  });
}, 180_000);

test('sidebar delete removes moved owned chats and keeps unrelated chats', async () => {
  await withChromiumFixture('workflow-sidebar-delete-branch', async ({ page, integration, assertNoBrowserErrors }) => {
    await page.addInitScript(seedLocalSettings, {
      sidebarNestDelegatedChats: true,
      collapseDelegatedChatsByDefault: false,
      sidebarHideIdleDelegatedChats: false,
    });
    const { client } = integration;
    const prompt = 'Synthetic moved prompt';
    const { run: { runId }, chatId } = await launchAgentRun(integration, 'Synthetic moved branch', prompt);
    const title = 'Synthetic moved child';
    await client.updateSessionName(chatId, title);
    const parentChatId = await seedChat(integration, 'Synthetic independent parent');
    await client.put('/api/v1/chats/parent', { chatId, parentChatId });
    const sidebar = await openSidebar(page, integration, `/chat/${parentChatId}`);
    await browserExpect(chatRow(sidebar, chatId)).toBeVisible();
    await browserExpect(workflowRow(sidebar, runId).locator(`[data-sidebar-workflow-jump-chat="${chatId}"]`)).toBeVisible();

    await workflowRow(sidebar, runId).locator('[data-sidebar-workflow-run]').click();
    const surface = runSurface(page, `workflow-run:${runId}`);
    await browserExpect(surface.locator('[data-workflow-run-status="completed"]')).toBeVisible();
    await chatRow(sidebar, chatId).locator('[data-slot="chat-summary-header"]').click({ button: 'right' });
    await page.getByRole('menuitem', { name: 'Open in new window', exact: true }).click();
    await page.getByRole('menuitem', { name: 'Open new window below', exact: true }).click();
    const chatPanel = page.locator(`[data-conversation-panel-chat-id="${chatId}"]`).first();
    await browserExpect(chatPanel).toBeVisible();
    await browserExpect(chatPanel.getByText(prompt, { exact: true }).first()).toBeVisible();
    await browserExpect(surface).toBeVisible();

    const cancelled = await openRunConfirmation(sidebar, runId, RUN_DELETE_LABEL);
    const cancelledItems = cancelled.getByRole('listitem');
    await browserExpect(cancelledItems).toHaveCount(1);
    await browserExpect(cancelledItems.getByText(title, { exact: true })).toBeVisible();
    await browserExpect(cancelledItems.getByText(chatId, { exact: true })).toBeVisible();
    await cancelled.getByRole('button', { name: 'Cancel', exact: true }).click();
    await browserExpect(cancelled).toHaveCount(0);
    await browserExpect(surface).toBeVisible();
    await browserExpect(chatPanel).toBeVisible();
    await browserExpect(chatRow(sidebar, chatId)).toBeVisible();

    const confirmed = await openRunConfirmation(sidebar, runId, RUN_DELETE_LABEL);
    await browserExpect(confirmed.getByRole('listitem')).toHaveCount(1);
    const request = await confirmRunAction(confirmed, 'delete');
    expect(request.postDataJSON()).toEqual({
      requestId: expect.any(String), runId, expectedChildChatIds: [chatId],
    });
    await browserExpect(workflowRow(sidebar, runId)).toHaveCount(0);
    await browserExpect(chatRow(sidebar, chatId)).toHaveCount(0);
    await browserExpect.poll(async () =>
      !(await surface.isVisible()) || await surface.getByText('This workflow run is unavailable.').isVisible(),
    ).toBe(true);
    await browserExpect.poll(async () =>
      !(await chatPanel.isVisible())
      || await chatPanel.getByText(/unavailable|no longer exists|not available/i).first().isVisible(),
    ).toBe(true);
    await browserExpect(chatRow(sidebar, parentChatId)).toBeVisible();
    expect((await client.listChats()).sessions.map(chat => chat.id)).toEqual([parentChatId]);
    await chatRow(sidebar, parentChatId).locator('[data-slot="chat-summary-header"]').click();
    await browserExpect(page.locator(`[data-conversation-panel-chat-id="${parentChatId}"]`).first()).toBeVisible();
    assertNoBrowserErrors();
  });
}, 180_000);

test('sidebar archive keeps an unrelated delegated descendant out of the owned branch', async () => {
  await withChromiumFixture('workflow-sidebar-archive-branch', async ({ page, integration, assertNoBrowserErrors }) => {
    await page.addInitScript(seedLocalSettings, {
      sidebarNestDelegatedChats: true,
      collapseDelegatedChatsByDefault: false,
      sidebarHideIdleDelegatedChats: false,
    });
    const { run: { runId }, chatId } = await launchAgentRun(integration, 'Synthetic archive branch', 'Synthetic archive prompt');
    const unrelated = await seedChat(integration, 'Synthetic unrelated descendant');
    await integration.client.put('/api/v1/chats/parent', { chatId: unrelated, parentChatId: chatId });
    const sidebar = await openSidebar(page, integration, `/chat/${unrelated}`);
    await browserExpect(chatRow(sidebar, unrelated)).toHaveAttribute('data-sidebar-row-depth', '2');
    const dialog = await openRunConfirmation(sidebar, runId, 'Archive');
    await browserExpect(dialog.getByText(/run and its owned chats will be archived together/)).toBeVisible();
    await confirmRunAction(dialog, 'archive');
    await browserExpect(chatRow(sidebar, runId)).toHaveAttribute('data-sidebar-virtual-list-row', 'archived');
    const snapshot = await integration.client.listChats();
    const archivedIds = [
      ...snapshot.sessions.filter(chat => chat.isArchived).map(chat => chat.id),
      ...snapshot.workflowRuns.filter(run => run.isArchived).map(run => run.runId),
    ];
    expect(new Set(archivedIds)).toEqual(new Set([runId, chatId]));
    expect(snapshot.sidebarOrder.indexOf(unrelated)).toBeLessThan(
      Math.min(...archivedIds.map(id => snapshot.sidebarOrder.indexOf(id))),
    );
    assertNoBrowserErrors();
  });
}, 180_000);
