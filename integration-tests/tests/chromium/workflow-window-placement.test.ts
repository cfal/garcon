import { test } from 'bun:test';
import { expect } from 'playwright/test';
import type { BrowserContext, Locator, Page } from 'playwright';
import type { WorkflowRunDetail } from '../../../contract/workflow-types.js';
import {
  authenticateChromiumContext,
  withChromiumFixture,
} from '../../support/chromium-fixture.js';
import type { IntegrationFixture } from '../../support/integration-fixture.js';
import { seedLocalSettings } from '../../support/local-settings-seed.js';
import { dismissWorkflowSetup, liveActions, runSurface } from '../../support/workflow-browser.js';
import {
  launchAgentRun,
  launchInstantRun,
  launchWorkflow,
  saveWorkflowSource,
  seedChat,
  sidebarRun,
  singleFileWorkflowBundle,
  waitForRunDetail,
} from '../../support/workflow-runs.js';
import { canonicalWorkspaceSnapshot } from '../../../web/src/lib/workspace/canonical-layout.js';
import { serializeWorkspaceLayout } from '../../../web/src/lib/workspace/layout-schema.js';
import { collectWindowNodes } from '../../../web/src/lib/workspace/window-tree.js';
import { reduceWorkspaceLayout } from '../../../web/src/lib/workspace/workspace-layout.svelte.js';
import {
  chatViewSurfaceId,
  portableSingletonDescriptor,
  workflowRunSurface,
  type WorkspaceLayoutMutation,
  type WorkspaceLayoutSnapshot,
} from '../../../web/src/lib/workspace/surface-types.js';

const MAIN = 'window-main';
const RIGHT = 'window-right';

function twoChatLayout(
  leftChatId: string,
  rightChatId: string,
  mainAncillary = false,
): WorkspaceLayoutSnapshot {
  const mutations: WorkspaceLayoutMutation[] = [
    { type: 'close-window', windowId: 'window-files' },
    { type: 'set-window-chat', windowId: MAIN, chatId: leftChatId },
    {
      type: 'open-chat-in-new-window',
      chatId: rightChatId,
      targetWindowId: MAIN,
      edge: 'right',
      newWindowId: RIGHT,
      partitionId: 'partition-right',
    },
  ];
  if (mainAncillary) {
    mutations.push({
      type: 'register-surface',
      surface: portableSingletonDescriptor('files'),
      windowId: MAIN,
    });
  }
  return reduceWorkspaceLayout(canonicalWorkspaceSnapshot(), mutations);
}

function chatAndRunLayout(
  leftChatId: string,
  runId: string,
  runInactive = false,
): WorkspaceLayoutSnapshot {
  const mutations: WorkspaceLayoutMutation[] = [
    { type: 'close-window', windowId: 'window-files' },
    { type: 'set-window-chat', windowId: MAIN, chatId: leftChatId },
    {
      type: 'register-surface-in-new-window',
      surface: workflowRunSurface(runId),
      targetWindowId: MAIN,
      edge: 'right',
      newWindowId: RIGHT,
      partitionId: 'partition-right',
    },
  ];
  if (runInactive) {
    mutations.push(
      {
        type: 'register-surface',
        surface: portableSingletonDescriptor('files'),
        windowId: RIGHT,
      },
      {
        type: 'activate-window-tab',
        windowId: RIGHT,
        surfaceId: 'singleton:files',
      },
    );
  }
  return reduceWorkspaceLayout(canonicalWorkspaceSnapshot(), mutations);
}

async function openSeededDesktop(
  page: Page,
  integration: IntegrationFixture,
  layout: WorkspaceLayoutSnapshot,
  settings: Record<string, unknown>,
  initialChatId: string,
): Promise<Locator> {
  await page.setViewportSize({ width: 1600, height: 900 });
  await page.addInitScript(seedLocalSettings, settings);
  await page.addInitScript(
    (serialized: string) => {
      try {
        if (sessionStorage.getItem('workflow-window-placement-seeded')) return;
        localStorage.setItem('workspace_layout_v2', serialized);
        sessionStorage.setItem('workflow-window-placement-seeded', '1');
      } catch {}
    },
    JSON.stringify(serializeWorkspaceLayout(layout)),
  );
  await page.goto(`${integration.garcon.baseUrl}/chat/${initialChatId}`);
  await dismissWorkflowSetup(page);
  const sidebar = page.locator('[data-workspace-chat-list]');
  await expect(sidebar).toBeVisible();
  return sidebar;
}

function windowSection(page: Page, windowId: string): Locator {
  return page.locator(`[data-workspace-window-id="${windowId}"]`);
}

async function expectWindowCurrent(page: Page, windowId: string): Promise<void> {
  await expect(
    page.locator(`[data-workspace-window-id="${windowId}"][data-workspace-window-current="true"]`),
  ).toHaveCount(1);
}

async function expectWindowNotCurrent(page: Page, windowId: string): Promise<void> {
  expect(
    await windowSection(page, windowId).getAttribute('data-workspace-window-current'),
  ).not.toBe('true');
}

async function expectRunRoute(page: Page, runId: string): Promise<void> {
  await expect
    .poll(() => {
      const url = new URL(page.url());
      return (
        url.pathname.endsWith('/') &&
        url.searchParams.getAll('workflowRun').length === 1 &&
        url.searchParams.get('workflowRun') === runId
      );
    })
    .toBe(true);
}

async function expectChatRoute(page: Page, chatId: string): Promise<void> {
  await expect
    .poll(() => {
      const url = new URL(page.url());
      return (
        url.searchParams.get('workflowRun') === null && url.pathname.endsWith(`/chat/${chatId}`)
      );
    })
    .toBe(true);
}

function panelInWindow(page: Page, windowId: string, chatId: string): Locator {
  return windowSection(page, windowId).locator(`[data-conversation-panel-chat-id="${chatId}"]`);
}

function chatPanel(chatId: string, page: Page): Locator {
  return page.locator(`[data-conversation-panel][data-conversation-panel-chat-id="${chatId}"]`);
}

async function windowTabIds(page: Page, windowId: string): Promise<string[]> {
  return page
    .locator(`[data-workspace-window-tabs="${windowId}"] [role="tab"]`)
    .evaluateAll(
      (tabs, prefix) =>
        tabs.map((tab) => (tab.id.startsWith(prefix) ? tab.id.slice(prefix.length) : tab.id)),
      `${windowId}-tab-`,
    );
}

async function expectOnePrimaryTabPerWindow(
  page: Page,
  expectedWindowCount: number,
): Promise<void> {
  const summary = await page.locator('[data-workspace-window-id]').evaluateAll((sections) =>
    sections.map((section) => {
      const windowId = section.getAttribute('data-workspace-window-id') ?? '';
      const prefix = `${windowId}-tab-`;
      const ids = [
        ...section.querySelectorAll<HTMLElement>('[data-workspace-window-tabs] [role="tab"]'),
      ].map((tab) => (tab.id.startsWith(prefix) ? tab.id.slice(prefix.length) : tab.id));
      return {
        windowId,
        ids,
        primaryCount: ids.filter(
          (id) => id.startsWith('chat-view:') || id.startsWith('workflow-run:'),
        ).length,
      };
    }),
  );
  expect(summary.map((entry) => entry.windowId)).toHaveLength(expectedWindowCount);
  for (const entry of summary) {
    expect(entry.primaryCount, entry.windowId).toBeLessThanOrEqual(1);
    expect(new Set(entry.ids).size, entry.windowId).toBe(entry.ids.length);
  }
  const runTabs = summary.flatMap((entry) =>
    entry.ids.filter((id) => id.startsWith('workflow-run:')),
  );
  expect(new Set(runTabs).size).toBe(runTabs.length);
}

async function persistedWindows(
  page: Page,
): Promise<{ id: string; order: string[]; active: string }[]> {
  return page.evaluate(() => {
    type Ref = {
      type?: string;
      chatId?: string | null;
      runId?: string;
      kind?: string;
    };
    type Node = {
      type?: string;
      id?: string;
      order?: Ref[];
      active?: Ref | null;
      children?: Node[];
    };
    const label = (ref: Ref | null | undefined): string => {
      if (!ref) return '';
      if (ref.type === 'chat') return `chat:${ref.chatId ?? 'null'}`;
      if (ref.type === 'workflow-run') return `run:${ref.runId ?? ''}`;
      if (ref.type === 'singleton') return `singleton:${ref.kind ?? ''}`;
      return ref.type ?? '';
    };
    const raw = localStorage.getItem('workspace_layout_v2');
    if (!raw) return [];
    const parsed = JSON.parse(raw) as { root?: Node };
    const out: { id: string; order: string[]; active: string }[] = [];
    const visit = (node: Node | undefined): void => {
      if (!node) return;
      if (node.type === 'window') {
        out.push({
          id: node.id ?? '',
          order: (node.order ?? []).map(label),
          active: label(node.active),
        });
        return;
      }
      for (const child of node.children ?? []) visit(child);
    };
    visit(parsed.root);
    return out;
  });
}

function primaryKeys(order: readonly string[]): string[] {
  return order.filter((key) => key.startsWith('chat:') || key.startsWith('run:')).sort();
}

async function persistedPrimaries(page: Page): Promise<Record<string, string[]>> {
  const windows = await persistedWindows(page);
  return Object.fromEntries(windows.map((window) => [window.id, primaryKeys(window.order)]));
}

function owningRunTrigger(scope: Locator, runId: string): Locator {
  return scope.locator(`[data-owning-run-trigger][data-owning-run-id="${runId}"]`);
}

async function sampleReadingPosition(feed: Locator, frames: number) {
  return feed.evaluate(
    async (viewport, count) => {
      const samples: { rowId: string; offset: number }[] = [];
      for (let frame = 0; frame < count; frame += 1) {
        await new Promise<void>((resolve) => requestAnimationFrame(() => resolve()));
        const { top, bottom } = viewport.getBoundingClientRect();
        const row = [...viewport.querySelectorAll<HTMLElement>('[data-chat-row-id]')]
          .map((el) => ({ rowId: el.dataset.chatRowId ?? '', rect: el.getBoundingClientRect() }))
          .filter(({ rect }) => rect.bottom > top && rect.top < bottom)
          .sort((left, right) => left.rect.top - right.rect.top)[0];
        samples.push({ rowId: row?.rowId ?? '', offset: row ? row.rect.top - top : 0 });
      }
      return samples;
    },
    frames,
  );
}

for (const swap of [true, false]) {
  test(`desktop Workflow tray replaces current chat with an unopened owning run when swap is ${swap}`, async () => {
    await withChromiumFixture(
      `workflow-tray-replace-${swap}`,
      async ({ page, integration, assertNoBrowserErrors }) => {
        const { run, chatId: childChatId } = await launchAgentRun(
          integration,
          `Synthetic Tray Replace ${swap}`,
          'Synthetic tray replace prompt',
        );
        const otherChatId = await seedChat(integration, `Synthetic Other Window Chat ${swap}`);
        expect((await sidebarRun(integration.client, run.runId)).ownedChatIds).toContain(
          childChatId,
        );

        await openSeededDesktop(
          page,
          integration,
          twoChatLayout(childChatId, otherChatId, true),
          { swapDraggedOpenChats: swap, sidebarHideIdleDelegatedChats: false },
          childChatId,
        );

        const mainWindow = windowSection(page, MAIN);
        await expect(mainWindow).toBeVisible();
        await expect(windowSection(page, RIGHT)).toBeVisible();
        await expect(mainWindow).toHaveAttribute(
          'data-workspace-window-active-surface',
          chatViewSurfaceId(MAIN),
        );
        await expect(panelInWindow(page, MAIN, childChatId)).toBeVisible();
        await expect(panelInWindow(page, RIGHT, otherChatId)).toBeVisible();
        expect(await windowTabIds(page, MAIN)).toContain('singleton:files');
        const trigger = owningRunTrigger(mainWindow, run.runId);
        await expect(trigger).toHaveCount(1);
        await expect(trigger).toBeVisible();

        await trigger.click();

        const runSurfaceId = workflowRunSurface(run.runId).id;
        await expect(mainWindow).toHaveAttribute(
          'data-workspace-window-active-surface',
          runSurfaceId,
        );
        await expectWindowCurrent(page, MAIN);
        await expect(runSurface(page, runSurfaceId)).toHaveCount(1);
        await expect(
          windowSection(page, MAIN).locator(`[data-workflow-run-surface="${runSurfaceId}"]`),
        ).toBeVisible();
        await expect(chatPanel(childChatId, page)).toHaveCount(0);
        await expect(panelInWindow(page, RIGHT, otherChatId)).toBeVisible();
        expect(await windowTabIds(page, MAIN)).toContain('singleton:files');
        await expectOnePrimaryTabPerWindow(page, 2);
        await expect
          .poll(() => persistedPrimaries(page))
          .toEqual({
            [MAIN]: [`run:${run.runId}`],
            [RIGHT]: [`chat:${otherChatId}`],
          });
        assertNoBrowserErrors();
      },
    );
  }, 180_000);
}

for (const targetActive of [true, false]) {
  test(`desktop Workflow tray focuses an already-open owning run without swapping when swap is false (target active tab: ${targetActive})`, async () => {
    await withChromiumFixture(
      `workflow-tray-focus-false-${targetActive}`,
      async ({ page, integration, assertNoBrowserErrors }) => {
        const { run, chatId: childChatId } = await launchAgentRun(
          integration,
          `Synthetic Tray Focus ${targetActive}`,
          'Synthetic tray focus prompt',
        );
        await openSeededDesktop(
          page,
          integration,
          chatAndRunLayout(childChatId, run.runId, !targetActive),
          { swapDraggedOpenChats: false, sidebarHideIdleDelegatedChats: false },
          childChatId,
        );

        const mainWindow = windowSection(page, MAIN);
        const rightWindow = windowSection(page, RIGHT);
        const runSurfaceId = workflowRunSurface(run.runId).id;
        await expect(mainWindow).toHaveAttribute(
          'data-workspace-window-active-surface',
          chatViewSurfaceId(MAIN),
        );
        await expect(panelInWindow(page, MAIN, childChatId)).toBeVisible();
        if (targetActive) {
          await expect(rightWindow).toHaveAttribute(
            'data-workspace-window-active-surface',
            runSurfaceId,
          );
        } else {
          await expect(rightWindow).toHaveAttribute(
            'data-workspace-window-active-surface',
            'singleton:files',
          );
          await expect(runSurface(page, runSurfaceId)).not.toBeVisible();
          expect(await windowTabIds(page, RIGHT)).toContain(runSurfaceId);
        }

        const trigger = owningRunTrigger(mainWindow, run.runId);
        await expect(trigger).toHaveCount(1);
        await expect(trigger).toBeVisible();
        await trigger.click();

        await expect(rightWindow).toHaveAttribute(
          'data-workspace-window-active-surface',
          runSurfaceId,
        );
        await expectWindowCurrent(page, RIGHT);
        await expect(runSurface(page, runSurfaceId)).toHaveCount(1);
        await expect(
          windowSection(page, RIGHT).locator(`[data-workflow-run-surface="${runSurfaceId}"]`),
        ).toBeVisible();
        await expect(mainWindow).toHaveAttribute(
          'data-workspace-window-active-surface',
          chatViewSurfaceId(MAIN),
        );
        await expect(panelInWindow(page, MAIN, childChatId)).toBeVisible();
        if (!targetActive) expect(await windowTabIds(page, RIGHT)).toContain('singleton:files');
        await expectOnePrimaryTabPerWindow(page, 2);
        await expect
          .poll(() => persistedPrimaries(page))
          .toEqual({
            [MAIN]: [`chat:${childChatId}`],
            [RIGHT]: [`run:${run.runId}`],
          });
        assertNoBrowserErrors();
      },
    );
  }, 180_000);

  test(`desktop Workflow tray swaps an already-open owning run into the source window when swap is true (target active tab: ${targetActive})`, async () => {
    await withChromiumFixture(
      `workflow-tray-swap-true-${targetActive}`,
      async ({ page, integration, assertNoBrowserErrors }) => {
        const { run, chatId: childChatId } = await launchAgentRun(
          integration,
          `Synthetic Tray Swap ${targetActive}`,
          'Synthetic tray swap prompt',
        );
        await openSeededDesktop(
          page,
          integration,
          chatAndRunLayout(childChatId, run.runId, !targetActive),
          { swapDraggedOpenChats: true, sidebarHideIdleDelegatedChats: false },
          childChatId,
        );

        const mainWindow = windowSection(page, MAIN);
        const rightWindow = windowSection(page, RIGHT);
        const runSurfaceId = workflowRunSurface(run.runId).id;
        await expect(mainWindow).toHaveAttribute(
          'data-workspace-window-active-surface',
          chatViewSurfaceId(MAIN),
        );
        await expect(panelInWindow(page, MAIN, childChatId)).toBeVisible();
        if (!targetActive) {
          await expect(rightWindow).toHaveAttribute(
            'data-workspace-window-active-surface',
            'singleton:files',
          );
          expect(await windowTabIds(page, RIGHT)).toContain(runSurfaceId);
        }

        const trigger = owningRunTrigger(mainWindow, run.runId);
        await expect(trigger).toHaveCount(1);
        await expect(trigger).toBeVisible();
        await trigger.click();

        await expect(mainWindow).toHaveAttribute(
          'data-workspace-window-active-surface',
          runSurfaceId,
        );
        await expectWindowCurrent(page, MAIN);
        await expect(runSurface(page, runSurfaceId)).toHaveCount(1);
        await expect(
          windowSection(page, MAIN).locator(`[data-workflow-run-surface="${runSurfaceId}"]`),
        ).toBeVisible();
        await expect(panelInWindow(page, MAIN, childChatId)).toHaveCount(0);
        await expect
          .poll(() => persistedPrimaries(page))
          .toEqual({
            [MAIN]: [`run:${run.runId}`],
            [RIGHT]: [`chat:${childChatId}`],
          });
        if (targetActive) {
          await expect(chatPanel(childChatId, page)).toHaveCount(1);
          await expect(panelInWindow(page, RIGHT, childChatId)).toBeVisible();
        } else {
          expect(await windowTabIds(page, RIGHT)).toContain('singleton:files');
          expect(await windowTabIds(page, MAIN)).not.toContain('singleton:files');
        }
        await expectOnePrimaryTabPerWindow(page, 2);
        assertNoBrowserErrors();
      },
    );
  }, 180_000);

  test(`ordinary sidebar run click focuses an open run without swapping when chat swap is true (target active tab: ${targetActive})`, async () => {
    await withChromiumFixture(
      `workflow-sidebar-run-focus-${targetActive}`,
      async ({ page, integration, assertNoBrowserErrors }) => {
        const run = await launchInstantRun(
          integration,
          `Synthetic Sidebar Focus Run ${targetActive}`,
        );
        const otherChatId = await seedChat(
          integration,
          `Synthetic Sidebar Source Chat ${targetActive}`,
        );
        const sidebar = await openSeededDesktop(
          page,
          integration,
          chatAndRunLayout(otherChatId, run.runId, !targetActive),
          { swapDraggedOpenChats: true, sidebarHideIdleDelegatedChats: false },
          otherChatId,
        );

        const mainWindow = windowSection(page, MAIN);
        const rightWindow = windowSection(page, RIGHT);
        const runSurfaceId = workflowRunSurface(run.runId).id;
        await expectWindowCurrent(page, MAIN);
        await expect(panelInWindow(page, MAIN, otherChatId)).toBeVisible();

        const runButton = sidebar.locator(`[data-sidebar-workflow-run="${run.runId}"]`);
        await expect(runButton).toBeVisible();
        await runButton.click();

        await expectWindowCurrent(page, RIGHT);
        await expect(rightWindow).toHaveAttribute(
          'data-workspace-window-active-surface',
          runSurfaceId,
        );
        await expect(runSurface(page, runSurfaceId)).toHaveCount(1);
        await expect(panelInWindow(page, MAIN, otherChatId)).toBeVisible();
        await expect(mainWindow).toHaveAttribute(
          'data-workspace-window-active-surface',
          chatViewSurfaceId(MAIN),
        );
        await expectOnePrimaryTabPerWindow(page, 2);
        await expect
          .poll(() => persistedPrimaries(page))
          .toEqual({
            [MAIN]: [`chat:${otherChatId}`],
            [RIGHT]: [`run:${run.runId}`],
          });
        assertNoBrowserErrors();
      },
    );
  }, 180_000);
}

test('ordinary sidebar child chat click focuses an open child without swapping when chat swap is true', async () => {
  await withChromiumFixture(
    'workflow-sidebar-child-focus-swap-on',
    async ({ page, integration, assertNoBrowserErrors }) => {
      const plainChatId = await seedChat(integration, 'Synthetic Sidebar Plain Chat');
      const { chatId: childChatId } = await launchAgentRun(
        integration,
        'Synthetic Sidebar Child Run',
        'Synthetic sidebar child prompt',
      );
      const sidebar = await openSeededDesktop(
        page,
        integration,
        twoChatLayout(plainChatId, childChatId),
        {
          swapDraggedOpenChats: true,
          sidebarHideIdleDelegatedChats: false,
          collapseDelegatedChatsByDefault: false,
        },
        plainChatId,
      );

      const mainWindow = windowSection(page, MAIN);
      const rightWindow = windowSection(page, RIGHT);
      await expectWindowCurrent(page, MAIN);
      await expect(panelInWindow(page, MAIN, plainChatId)).toBeVisible();
      await expect(panelInWindow(page, RIGHT, childChatId)).toBeVisible();

      const childRow = sidebar.locator(`[data-sidebar-virtual-row="${childChatId}"]`);
      await expect(childRow).toBeVisible();
      await childRow.locator('[data-slot="chat-summary-header"]').click();

      await expectWindowCurrent(page, RIGHT);
      await expect(panelInWindow(page, RIGHT, childChatId)).toBeVisible();
      await expect(panelInWindow(page, MAIN, plainChatId)).toBeVisible();
      await expect(mainWindow).toHaveAttribute(
        'data-workspace-window-active-surface',
        chatViewSurfaceId(MAIN),
      );
      await expect(page).toHaveURL(new RegExp(`/chat/${childChatId}$`));
      await expectOnePrimaryTabPerWindow(page, 2);
      await expect
        .poll(() => persistedPrimaries(page))
        .toEqual({
          [MAIN]: [`chat:${plainChatId}`],
          [RIGHT]: [`chat:${childChatId}`],
        });

      await childRow.locator('[data-slot="chat-summary-header"]').click();
      await expect(panelInWindow(page, RIGHT, childChatId)).toBeVisible();
      await expect(panelInWindow(page, MAIN, plainChatId)).toBeVisible();
      await expectOnePrimaryTabPerWindow(page, 2);
      await expect
        .poll(() => persistedPrimaries(page))
        .toEqual({
          [MAIN]: [`chat:${plainChatId}`],
          [RIGHT]: [`chat:${childChatId}`],
        });
      assertNoBrowserErrors();
    },
  );
}, 180_000);

async function dragSidebarRowToWindow(
  page: Page,
  sidebar: Locator,
  rowKey: string,
  windowId: string,
  zone: 'center' | 'bottom',
  previewZone: 'center' | 'bottom',
  previewLabel: string,
): Promise<void> {
  const source = sidebar.locator(`[data-sidebar-virtual-row="${rowKey}"]`);
  const target = windowSection(page, windowId);
  await source.hover();
  const from = await source.boundingBox();
  const to = await target.boundingBox();
  if (!from || !to) throw new Error('Missing sidebar drag geometry.');
  const startX = from.x + Math.min(96, from.width * 0.35);
  const startY = from.y + from.height / 2;
  const x = to.x + to.width / 2;
  const y = to.y + to.height * (zone === 'bottom' ? 0.8 : 0.5);
  await page.mouse.move(startX, startY);
  await page.mouse.down();
  try {
    await page.mouse.move(startX + 24, startY, { steps: 4 });
    await page.mouse.move(x, y, { steps: 16 });
    await page.mouse.move(x + 1, y);
    await expect(
      target.locator(`[data-workspace-window-drop-result="${previewZone}"]`),
    ).toHaveText(previewLabel);
  } finally {
    await page.mouse.up();
  }
  await expect(page.locator('[data-workspace-window-drop-result]')).toHaveCount(0);
}

const sidebarEntryIds = (sidebar: Locator): Promise<string[]> =>
  sidebar
    .locator('[data-sidebar-virtual-row]')
    .evaluateAll((rows) => rows.map((row) => row.getAttribute('data-sidebar-virtual-row') ?? ''));

function expectPrimaries(page: Page, expected: Record<string, string[]>): Promise<void> {
  return expect.poll(() => persistedPrimaries(page)).toEqual(expected);
}

for (const sortMode of ['manual', 'recent'] as const) {
  test(`sidebar workflow run center drag under ${sortMode} sort replaces chat and run slots without reordering`, async () => {
    await withChromiumFixture(
      `workflow-run-drag-center-replace-${sortMode}`,
      async ({ page, integration, assertNoBrowserErrors }) => {
        const chatId = await seedChat(integration, `Synthetic Drag Replace Host ${sortMode}`);
        const otherChatId = await seedChat(integration, `Synthetic Drag Replace Peer ${sortMode}`);
        const runA = await launchInstantRun(integration, `Synthetic Drag Replace Run A ${sortMode}`);
        const runB = await launchInstantRun(integration, `Synthetic Drag Replace Run B ${sortMode}`);
        const sidebar = await openSeededDesktop(
          page,
          integration,
          twoChatLayout(chatId, otherChatId, true),
          {
            sidebarSortMode: sortMode,
            swapDraggedOpenChats: true,
            sidebarHideIdleDelegatedChats: false,
          },
          chatId,
        );
        const main = windowSection(page, MAIN);
        await expectWindowCurrent(page, MAIN);
        await expect(panelInWindow(page, MAIN, chatId)).toBeVisible();
        for (const id of [chatId, otherChatId, runA.runId, runB.runId]) {
          await expect(sidebar.locator(`[data-sidebar-virtual-row="${id}"]`)).toBeVisible();
        }
        const orderBefore = await sidebarEntryIds(sidebar);
        const reorderRequests: string[] = [];
        page.on('request', (request) => {
          if (request.method() === 'POST' && new URL(request.url()).pathname === '/api/v1/chats/reorder') {
            reorderRequests.push(request.url());
          }
        });
        const expectMainRun = async (runId: string) => {
          const surfaceId = workflowRunSurface(runId).id;
          await expectRunRoute(page, runId);
          await expectWindowCurrent(page, MAIN);
          await expect(main).toHaveAttribute('data-workspace-window-active-surface', surfaceId);
          await expect(runSurface(page, surfaceId)).toHaveCount(1);
          await expect(runSurface(page, surfaceId)).toBeVisible();
          await expect(chatPanel(chatId, page)).toHaveCount(0);
          await expect(panelInWindow(page, RIGHT, otherChatId)).toBeVisible();
          await expectPrimaries(page, { [MAIN]: [`run:${runId}`], [RIGHT]: [`chat:${otherChatId}`] });
        };

        await dragSidebarRowToWindow(
          page, sidebar, runA.runId, MAIN, 'center', 'center', 'Replace existing chat',
        );
        await expectMainRun(runA.runId);
        await dragSidebarRowToWindow(
          page, sidebar, runB.runId, MAIN, 'center', 'center', 'Replace workflow run',
        );
        await expectMainRun(runB.runId);
        await expect(runSurface(page, workflowRunSurface(runA.runId).id)).toHaveCount(0);
        expect((await windowTabIds(page, MAIN)).sort()).toEqual(
          [workflowRunSurface(runB.runId).id, 'singleton:files'].sort(),
        );
        await expectOnePrimaryTabPerWindow(page, 2);
        expect(await sidebarEntryIds(sidebar)).toEqual(orderBefore);
        expect(reorderRequests).toEqual([]);
        assertNoBrowserErrors();
      },
    );
  }, 180_000);
}

for (const swap of [false, true]) {
  test(`sidebar workflow run center drag ${swap ? 'swaps and swaps back' : 'focuses'} an open run when chat swap is ${swap}`, async () => {
    await withChromiumFixture(
      `workflow-run-drag-center-swap-${swap}`,
      async ({ page, integration, assertNoBrowserErrors }) => {
        const chatId = await seedChat(integration, `Synthetic Drag Target Chat ${swap}`);
        const run = await launchInstantRun(integration, `Synthetic Drag Open Run ${swap}`);
        const runSurfaceId = workflowRunSurface(run.runId).id;
        const sidebar = await openSeededDesktop(
          page,
          integration,
          chatAndRunLayout(chatId, run.runId, !swap),
          { sidebarSortMode: 'recent', swapDraggedOpenChats: swap, sidebarHideIdleDelegatedChats: false },
          chatId,
        );
        const main = windowSection(page, MAIN);
        const right = windowSection(page, RIGHT);
        await expectWindowCurrent(page, MAIN);
        await expectChatRoute(page, chatId);
        if (!swap) {
          await expect(right).toHaveAttribute('data-workspace-window-active-surface', 'singleton:files');
          await expect(runSurface(page, runSurfaceId)).toHaveCount(0);
        }

        await dragSidebarRowToWindow(
          page,
          sidebar,
          run.runId,
          MAIN,
          'center',
          'center',
          swap ? 'Swap chat and workflow run' : 'Show existing workflow run',
        );
        await expectRunRoute(page, run.runId);
        await expect(runSurface(page, runSurfaceId)).toHaveCount(1);
        await expect(runSurface(page, runSurfaceId)).toBeVisible();
        if (swap) {
          await expectWindowCurrent(page, MAIN);
          await expect(main).toHaveAttribute('data-workspace-window-active-surface', runSurfaceId);
          await expect(chatPanel(chatId, page)).toHaveCount(1);
          await expect(panelInWindow(page, RIGHT, chatId)).toBeVisible();
          await expectPrimaries(page, { [MAIN]: [`run:${run.runId}`], [RIGHT]: [`chat:${chatId}`] });

          await dragSidebarRowToWindow(
            page, sidebar, chatId, MAIN, 'center', 'center', 'Swap chat and workflow run',
          );
          await expectChatRoute(page, chatId);
          await expectWindowCurrent(page, MAIN);
          await expect(main).toHaveAttribute('data-workspace-window-active-surface', chatViewSurfaceId(MAIN));
          await expect(panelInWindow(page, MAIN, chatId)).toBeVisible();
          await expect(right).toHaveAttribute('data-workspace-window-active-surface', runSurfaceId);
        } else {
          await expectWindowCurrent(page, RIGHT);
          await expect(right).toHaveAttribute('data-workspace-window-active-surface', runSurfaceId);
          await expect(main).toHaveAttribute('data-workspace-window-active-surface', chatViewSurfaceId(MAIN));
          await expect(panelInWindow(page, MAIN, chatId)).toBeVisible();
          expect((await windowTabIds(page, RIGHT)).sort()).toEqual(
            ['singleton:files', runSurfaceId].sort(),
          );
        }
        await expect(runSurface(page, runSurfaceId)).toHaveCount(1);
        await expectPrimaries(page, { [MAIN]: [`chat:${chatId}`], [RIGHT]: [`run:${run.runId}`] });
        await expectOnePrimaryTabPerWindow(page, 2);
        assertNoBrowserErrors();
      },
    );
  }, 180_000);
}

test('sidebar workflow run edge drags split for an unopened run and focus an already placed run', async () => {
  await withChromiumFixture(
    'workflow-run-drag-edge-split-and-focus',
    async ({ page, integration, assertNoBrowserErrors }) => {
      const chatId = await seedChat(integration, 'Synthetic Drag Split Host');
      const placed = await launchInstantRun(integration, 'Synthetic Drag Placed Run');
      const unopened = await launchInstantRun(integration, 'Synthetic Drag Unopened Run');
      const placedSurfaceId = workflowRunSurface(placed.runId).id;
      const unopenedSurfaceId = workflowRunSurface(unopened.runId).id;
      const sidebar = await openSeededDesktop(
        page,
        integration,
        chatAndRunLayout(chatId, placed.runId),
        { sidebarSortMode: 'recent', swapDraggedOpenChats: true, sidebarHideIdleDelegatedChats: false },
        chatId,
      );
      const main = windowSection(page, MAIN);
      const right = windowSection(page, RIGHT);
      await expectWindowCurrent(page, MAIN);
      await expect(right).toHaveAttribute('data-workspace-window-active-surface', placedSurfaceId);
      const mainBefore = await main.boundingBox();
      if (!mainBefore) throw new Error('Missing main window geometry.');

      await dragSidebarRowToWindow(
        page, sidebar, unopened.runId, MAIN, 'bottom', 'bottom', 'Open new window below',
      );
      await expect.poll(async () => (await persistedWindows(page)).length).toBe(3);
      const windowIds = (await persistedWindows(page)).map((entry) => entry.id);
      const createdId = windowIds.find((id) => id !== MAIN && id !== RIGHT);
      if (!createdId) throw new Error('Missing new workflow run split window.');
      const newWindow = windowSection(page, createdId);
      await expectRunRoute(page, unopened.runId);
      await expectWindowCurrent(page, createdId);
      await expect(newWindow).toHaveAttribute('data-workspace-window-active-surface', unopenedSurfaceId);
      expect(await windowTabIds(page, createdId)).toEqual([unopenedSurfaceId]);
      await expect(panelInWindow(page, MAIN, chatId)).toBeVisible();
      const newBox = await newWindow.boundingBox();
      if (!newBox) throw new Error('Missing new window geometry.');
      expect(Math.abs(newBox.x - mainBefore.x)).toBeLessThanOrEqual(2);
      expect(newBox.y).toBeGreaterThanOrEqual(mainBefore.y + mainBefore.height / 2 - 4);

      await dragSidebarRowToWindow(
        page, sidebar, placed.runId, MAIN, 'bottom', 'center', 'Show existing workflow run',
      );
      await expectRunRoute(page, placed.runId);
      await expectWindowCurrent(page, RIGHT);
      await expect(right).toHaveAttribute('data-workspace-window-active-surface', placedSurfaceId);
      await expect(main).toHaveAttribute('data-workspace-window-active-surface', chatViewSurfaceId(MAIN));
      await expect(newWindow).toHaveAttribute('data-workspace-window-active-surface', unopenedSurfaceId);
      await expect(runSurface(page, placedSurfaceId)).toHaveCount(1);
      await expect(runSurface(page, unopenedSurfaceId)).toHaveCount(1);
      await expectPrimaries(page, {
        [MAIN]: [`chat:${chatId}`],
        [RIGHT]: [`run:${placed.runId}`],
        [createdId]: [`run:${unopened.runId}`],
      });
      await expect(page.locator('[data-workspace-window-id]')).toHaveCount(3);
      expect((await persistedWindows(page)).map((entry) => entry.id).sort()).toEqual(
        [MAIN, RIGHT, createdId].sort(),
      );
      await expectOnePrimaryTabPerWindow(page, 3);
      assertNoBrowserErrors();
    },
  );
}, 180_000);


async function openMobilePage(
  touchContext: BrowserContext,
  integration: IntegrationFixture,
  layout: WorkspaceLayoutSnapshot,
  chatId: string,
): Promise<Page> {
  await authenticateChromiumContext(touchContext, integration);
  await touchContext.addInitScript(seedLocalSettings, {
    allowDirectChats: true,
    swapDraggedOpenChats: true,
    sidebarHideIdleDelegatedChats: false,
    collapseDelegatedChatsByDefault: false,
  });
  await touchContext.addInitScript(
    (serialized: string) => {
      try {
        if (location.origin !== 'null' && !localStorage.getItem('workspace_layout_v2')) {
          localStorage.setItem('workspace_layout_v2', serialized);
        }
      } catch {}
    },
    JSON.stringify(serializeWorkspaceLayout(layout)),
  );
  const page = await touchContext.newPage();
  page.setDefaultTimeout(30_000);
  page.setDefaultNavigationTimeout(30_000);
  await page.goto(`${integration.garcon.baseUrl}/chat/${chatId}`);
  await dismissWorkflowSetup(page);
  return page;
}

test('mobile Workflow tray and sidebar selections replace on-screen without duplicates or desktop rearrangement', async () => {
  await withChromiumFixture(
    'workflow-mobile-primary-replacement',
    async ({ browser, integration, watchBrowserErrors, assertNoBrowserErrors }, phase) => {
      const { run: ownedRun, chatId: childChatId } = await launchAgentRun(
        integration,
        'Synthetic Mobile Owned Run',
        'Synthetic mobile owned prompt',
      );
      const otherRun = await launchInstantRun(integration, 'Synthetic Mobile Other Run');
      const desktopLayout = chatAndRunLayout(childChatId, otherRun.runId);
      const touchContext = await browser.newContext({
        viewport: { width: 390, height: 844 },
        isMobile: true,
        hasTouch: true,
        serviceWorkers: 'block',
      });
      watchBrowserErrors(touchContext);
      try {
        const page = await openMobilePage(touchContext, integration, desktopLayout, childChatId);
        await expect(page.locator('.mobile-shell')).toHaveCount(1);
        await expect(chatPanel(childChatId, page)).toHaveCount(1);
        await expect(chatPanel(childChatId, page)).toBeVisible();

        const expectDesktopPreserved = async () => {
          await expect
            .poll(async () => {
              const windows = await persistedWindows(page);
              const primaries = windows.map((window) => primaryKeys(window.order));
              return {
                ids: windows.map((window) => window.id),
                rightPrimaries: primaries[1] ?? [],
                maxPrimaries: Math.max(0, ...primaries.map((keys) => keys.length)),
                ownedDuplicates:
                  primaries.filter((keys) => keys.includes(`run:${ownedRun.runId}`)).length > 1,
              };
            })
            .toEqual({
              ids: [MAIN, RIGHT],
              rightPrimaries: [`run:${otherRun.runId}`],
              maxPrimaries: 1,
              ownedDuplicates: false,
            });
          await expect(page.locator('[data-workspace-window-id]')).toHaveCount(2);
        };

        phase('replacing an unplaced chat on mobile with its owning run from the Workflow tray');
        const trayTrigger = page.locator(
          `[data-owning-run-trigger][data-owning-run-id="${ownedRun.runId}"]`,
        );
        await expect(trayTrigger).toHaveCount(1);
        await expect(trayTrigger).toBeVisible();
        await trayTrigger.tap();
        const ownedRunSurface = runSurface(page, workflowRunSurface(ownedRun.runId).id);
        await expect(ownedRunSurface).toHaveCount(1);
        await expect(ownedRunSurface).toBeVisible();
        await expect(page.locator('[data-conversation-panel]')).toHaveCount(0);
        await expectDesktopPreserved();

        phase('navigating to the idle run child through the drawer replaces the run on-screen');
        await page.getByRole('button', { name: 'Back', exact: true }).tap();
        await expect(chatPanel(childChatId, page)).toHaveCount(1);
        await expect(chatPanel(childChatId, page)).toBeVisible();
        await expectChatRoute(page, childChatId);
        await expect(page.locator('[data-workflow-run-surface]')).toHaveCount(0);
        await page.getByRole('button', { name: 'Menu', exact: true }).tap();
        const drawer = page.getByRole('dialog', { name: 'Chats', exact: true });
        await expect(drawer).toBeVisible();
        const childRow = drawer.locator(`[data-sidebar-virtual-row="${childChatId}"]`);
        await expect(childRow).toBeVisible();
        await childRow.locator('[data-slot="chat-summary-header"]').tap();
        await expect(drawer).toHaveCount(0);
        await expect(chatPanel(childChatId, page)).toHaveCount(1);
        await expect(chatPanel(childChatId, page)).toBeVisible();
        await expect(page.locator('[data-workflow-run-surface]')).toHaveCount(0);
        await expectDesktopPreserved();

        phase('reopening an already placed owning run from the tray does not duplicate it');
        await expect(trayTrigger).toHaveCount(1);
        await expect(trayTrigger).toBeVisible();
        await trayTrigger.tap();
        await expect(ownedRunSurface).toHaveCount(1);
        await expect(ownedRunSurface).toBeVisible();
        await expect(page.locator('[data-workflow-run-surface]')).toHaveCount(1);
        await expect(page.locator('[data-conversation-panel]')).toHaveCount(0);
        await expectDesktopPreserved();

        phase('opening an already desktop-placed run from the mobile drawer replaces on-screen');
        await page.getByRole('button', { name: 'Back', exact: true }).tap();
        await expect(chatPanel(childChatId, page)).toHaveCount(1);
        await expect(chatPanel(childChatId, page)).toBeVisible();
        await expectChatRoute(page, childChatId);
        await expect(page.locator('[data-workflow-run-surface]')).toHaveCount(0);
        await page.getByRole('button', { name: 'Menu', exact: true }).tap();
        await expect(drawer).toBeVisible();
        const otherRunButton = drawer.locator(`[data-sidebar-workflow-run="${otherRun.runId}"]`);
        await expect(otherRunButton).toBeVisible();
        await otherRunButton.tap();
        await expect(drawer).toHaveCount(0);
        const otherRunSurface = runSurface(page, workflowRunSurface(otherRun.runId).id);
        await expect(otherRunSurface).toHaveCount(1);
        await expect(otherRunSurface).toBeVisible();
        await expect(ownedRunSurface).toHaveCount(0);
        await expect(page.locator('[data-workflow-run-surface]')).toHaveCount(1);
        await expectDesktopPreserved();
      } finally {
        await touchContext.close();
      }
      assertNoBrowserErrors();
    },
  );
}, 180_000);

test('reloading a selected workflow run keeps the run and one primary tab and chat return restores the same chat', async () => {
  await withChromiumFixture(
    'workflow-run-reload-url-sync',
    async ({ page, integration, assertNoBrowserErrors }) => {
      const plainChatId = await seedChat(integration, 'Synthetic Reload Host Chat');
      const otherChatId = await seedChat(integration, 'Synthetic Reload Side Chat');
      const run = await launchInstantRun(integration, 'Synthetic Reload Selected Run');
      const runSurfaceId = workflowRunSurface(run.runId).id;

      const sidebar = await openSeededDesktop(
        page,
        integration,
        twoChatLayout(plainChatId, otherChatId),
        { swapDraggedOpenChats: true, sidebarHideIdleDelegatedChats: false },
        plainChatId,
      );
      await expectChatRoute(page, plainChatId);
      await expect(panelInWindow(page, MAIN, plainChatId)).toBeVisible();

      const runButton = sidebar.locator(`[data-sidebar-workflow-run="${run.runId}"]`);
      await expect(runButton).toBeVisible();
      await runButton.click();

      await expectRunRoute(page, run.runId);
      await expect(runSurface(page, runSurfaceId)).toHaveCount(1);
      await expect(runSurface(page, runSurfaceId)).toBeVisible();
      await expect(windowSection(page, MAIN)).toHaveAttribute(
        'data-workspace-window-active-surface',
        runSurfaceId,
      );
      await expectWindowCurrent(page, MAIN);
      await expectWindowNotCurrent(page, RIGHT);
      await expectOnePrimaryTabPerWindow(page, 2);
      await expect
        .poll(() => persistedPrimaries(page))
        .toEqual({
          [MAIN]: [`run:${run.runId}`],
          [RIGHT]: [`chat:${otherChatId}`],
        });

      await page.reload();
      await dismissWorkflowSetup(page);

      await expectRunRoute(page, run.runId);
      await expect(runSurface(page, runSurfaceId)).toHaveCount(1);
      await expect(runSurface(page, runSurfaceId)).toBeVisible();
      await expect(chatPanel(plainChatId, page)).toHaveCount(0);
      await expect(windowSection(page, MAIN)).toHaveAttribute(
        'data-workspace-window-active-surface',
        runSurfaceId,
      );
      await expect(page.locator('[data-workspace-window-id]')).toHaveCount(2);
      await expectOnePrimaryTabPerWindow(page, 2);
      await expect
        .poll(() => persistedPrimaries(page))
        .toEqual({
          [MAIN]: [`run:${run.runId}`],
          [RIGHT]: [`chat:${otherChatId}`],
        });

      await page.goBack();
      await expectChatRoute(page, plainChatId);
      await expect(chatPanel(plainChatId, page)).toHaveCount(1);
      await expect(panelInWindow(page, MAIN, plainChatId)).toBeVisible();
      await expect(runSurface(page, runSurfaceId)).not.toBeVisible();
      await expectOnePrimaryTabPerWindow(page, 2);

      const draftText = 'Unsent draft preserved across run switch';
      const draftBox = page.locator(
        `[data-conversation-composer-host="${chatViewSurfaceId(MAIN)}"] textarea`,
      );
      await expect(draftBox).toHaveCount(1);
      await expect(draftBox).toBeVisible();
      await draftBox.fill(draftText);
      await expect(draftBox).toHaveValue(draftText);

      await expect(runButton).toBeVisible();
      await runButton.click();
      await expectRunRoute(page, run.runId);
      await expect(runSurface(page, runSurfaceId)).toBeVisible();

      const plainRow = sidebar.locator(`[data-sidebar-virtual-row="${plainChatId}"]`);
      await expect(plainRow).toBeVisible();
      await plainRow.locator('[data-slot="chat-summary-header"]').click();
      await expectChatRoute(page, plainChatId);
      await expect(panelInWindow(page, MAIN, plainChatId)).toBeVisible();
      await expect(chatPanel(plainChatId, page)).toHaveCount(1);
      await expect(runSurface(page, runSurfaceId)).not.toBeVisible();
      await expectOnePrimaryTabPerWindow(page, 2);
      await expect(draftBox).toBeVisible();
      await expect(draftBox).toHaveValue(draftText);
      await expect
        .poll(() => persistedPrimaries(page))
        .toEqual({
          [MAIN]: [`chat:${plainChatId}`],
          [RIGHT]: [`chat:${otherChatId}`],
        });

      await page.goBack();
      await expectRunRoute(page, run.runId);
      await expect(runSurface(page, runSurfaceId)).toHaveCount(1);
      await expect(runSurface(page, runSurfaceId)).toBeVisible();
      await expectOnePrimaryTabPerWindow(page, 2);

      await page.goForward();
      await expectChatRoute(page, plainChatId);
      await expect(panelInWindow(page, MAIN, plainChatId)).toBeVisible();
      await expectOnePrimaryTabPerWindow(page, 2);
      assertNoBrowserErrors();
    },
  );
}, 180_000);

test('rapid run selections and direct chat navigation settle on the latest target without redirect loops', async () => {
  await withChromiumFixture(
    'workflow-run-route-guards',
    async ({ page, integration, assertNoBrowserErrors }) => {
      const chatOneId = await seedChat(integration, 'Synthetic Route Chat One');
      const chatTwoId = await seedChat(integration, 'Synthetic Route Chat Two');
      const runA = await launchInstantRun(integration, 'Synthetic Route Run A');
      const runB = await launchInstantRun(integration, 'Synthetic Route Run B');

      const sidebar = await openSeededDesktop(
        page,
        integration,
        twoChatLayout(chatOneId, chatTwoId),
        { swapDraggedOpenChats: true, sidebarHideIdleDelegatedChats: false },
        chatOneId,
      );

      const runAUrl = `${integration.garcon.baseUrl}/?workflowRun=${runA.runId}`;
      await page.goto(runAUrl);
      await dismissWorkflowSetup(page);
      await expectRunRoute(page, runA.runId);
      const runASurface = runSurface(page, workflowRunSurface(runA.runId).id);
      const runBSurface = runSurface(page, workflowRunSurface(runB.runId).id);
      await expect(runASurface).toBeVisible();
      await expect(runASurface).toHaveCount(1);

      const runBButton = sidebar.locator(`[data-sidebar-workflow-run="${runB.runId}"]`);
      const runAButton = sidebar.locator(`[data-sidebar-workflow-run="${runA.runId}"]`);
      await expect(runBButton).toBeVisible();

      await runBButton.click();
      await expectRunRoute(page, runB.runId);
      await expect(runBSurface).toBeVisible();
      await expect(runBSurface).toHaveCount(1);

      await runAButton.click();
      await runBButton.click();
      await runAButton.click();
      await expectRunRoute(page, runA.runId);
      await expect(runASurface).toBeVisible();
      await expect(runASurface).toHaveCount(1);
      await expect(runBSurface).not.toBeVisible();
      await expect(page.locator('[data-workspace-window-id]')).toHaveCount(2);
      await expectOnePrimaryTabPerWindow(page, 2);

      await page.goBack();
      await expectRunRoute(page, runB.runId);
      await expect(runBSurface).toBeVisible();
      await expectOnePrimaryTabPerWindow(page, 2);
      await page.goForward();
      await expectRunRoute(page, runA.runId);
      await expect(runASurface).toBeVisible();
      await expectOnePrimaryTabPerWindow(page, 2);

      await page.goto(`${integration.garcon.baseUrl}/chat/${chatTwoId}`);
      await dismissWorkflowSetup(page);
      await expectChatRoute(page, chatTwoId);
      await expect(chatPanel(chatTwoId, page)).toBeVisible();
      await page.evaluate(
        () =>
          new Promise<void>((resolve) =>
            requestAnimationFrame(() => requestAnimationFrame(() => resolve())),
          ),
      );
      await expectChatRoute(page, chatTwoId);
      await expect(chatPanel(chatTwoId, page)).toBeVisible();
      await expectWindowCurrent(page, RIGHT);
      await expect(panelInWindow(page, RIGHT, chatTwoId)).toBeVisible();
      await expect(chatPanel(chatTwoId, page)).toHaveCount(1);
      await expect(page.locator('[data-workspace-window-id]')).toHaveCount(2);
      await expectOnePrimaryTabPerWindow(page, 2);

      await page.goBack();
      await expectRunRoute(page, runA.runId);
      await expect(runASurface).toBeVisible();
      await expectOnePrimaryTabPerWindow(page, 2);
      assertNoBrowserErrors();
    },
  );
}, 180_000);

test('mobile browser history and rapid UI reopen retain an unsent pending decision draft', async () => {
  await withChromiumFixture(
    'workflow-mobile-history-draft-reopen',
    async ({ browser, integration, watchBrowserErrors, assertNoBrowserErrors }, phase) => {
      const chatId = await seedChat(integration, 'Synthetic Mobile History Host');
      const otherChatId = await seedChat(integration, 'Synthetic Mobile History Side');
      const code = `async def run(wf, inputs):
    return (await wf.ask("Continue?", name="gate", choices=[{"id": "continue", "fields": {"feedback": "text"}}]))["choice"]
workflow(name="Synthetic Mobile Decision", run=run)
`;
      const source = await saveWorkflowSource(
        integration.client,
        singleFileWorkflowBundle(code),
        'Synthetic Mobile Decision',
      );
      const run = await launchWorkflow(integration, source);
      const pending = await waitForRunDetail(
        integration,
        run.runId,
        (detail) => detail.run.status === 'awaiting-decision' && detail.pending.length === 1,
      );
      const operationId = pending.pending[0]!.operationId;
      const touchContext = await browser.newContext({
        viewport: { width: 390, height: 844 },
        isMobile: true,
        hasTouch: true,
        serviceWorkers: 'block',
      });
      watchBrowserErrors(touchContext);
      try {
        const layout = twoChatLayout(chatId, otherChatId, true);
        const page = await openMobilePage(touchContext, integration, layout, chatId);
        const drawer = page.getByRole('dialog', { name: 'Chats', exact: true });
        const runView = runSurface(page, workflowRunSurface(run.runId).id);
        const actions = liveActions(runView, operationId);
        const feedbackInput = actions.locator('[data-workflow-launch-input="feedback"]');
        const draftText = 'Synthetic unsent decision draft retained on mobile';
        const openDrawerRun = async () => {
          await page.getByRole('button', { name: 'Menu', exact: true }).tap();
          await drawer.locator(`[data-sidebar-workflow-run="${run.runId}"]`).tap();
          await expect(drawer).toHaveCount(0);
        };
        const expectedWindows = collectWindowNodes(layout.desktopRoot).map((win) => ({
          id: win.id,
          active: win.tabs.activeId,
        }));
        const expectDesktopPreserved = async () => {
          await expect(page.locator('[data-workspace-window-id]')).toHaveCount(2);
          await expect
            .poll(() =>
              page
                .locator('[data-workspace-window-id]')
                .evaluateAll((sections) =>
                  sections.map((section) => ({
                    id: section.getAttribute('data-workspace-window-id') ?? '',
                    active: section.getAttribute('data-workspace-window-active-surface') ?? '',
                  })),
                ),
            )
            .toEqual(expectedWindows);
        };
        const expectSoleChat = async () => {
          await expect(chatPanel(chatId, page)).toHaveCount(1);
          await expect(chatPanel(chatId, page)).toBeVisible();
          await expect(page.locator('[data-conversation-panel]:visible')).toHaveCount(1);
          await expect(page.locator('[data-workflow-run-surface]')).toHaveCount(0);
          await expectChatRoute(page, chatId);
          await expectDesktopPreserved();
        };
        const expectDraftRetained = async () => {
          await expect(runView).toHaveCount(1);
          await expect(runView).toBeVisible();
          await expect(page.locator('[data-workflow-run-surface]')).toHaveCount(1);
          await expect(page.locator('[data-conversation-panel]')).toHaveCount(0);
          await expect(actions.getByRole('radio', { name: 'continue', exact: true })).toBeChecked();
          await expect(feedbackInput).toHaveValue(draftText);
          await expectRunRoute(page, run.runId);
          await expectDesktopPreserved();
        };

        phase('browser Back and Forward move between chat and run without losing the draft');
        await expectSoleChat();
        await openDrawerRun();
        await expect(actions.getByRole('heading', { name: 'Continue?', exact: true })).toBeVisible();
        await actions.getByRole('radio', { name: 'continue', exact: true }).check();
        await feedbackInput.fill(draftText);
        await expectDraftRetained();
        await page.goBack();
        await expectSoleChat();
        await page.goForward();
        await expectDraftRetained();

        phase('rapid in-app Back and browser Back with immediate UI reopen keep the draft unsent');
        await page.getByRole('button', { name: 'Back', exact: true }).tap();
        await openDrawerRun();
        await expectDraftRetained();
        await page.goBack({ waitUntil: 'commit' });
        await openDrawerRun();
        await expectDraftRetained();
        const detail = await integration.client.get<WorkflowRunDetail>(
          `/api/v1/workflows/runs/detail?runId=${encodeURIComponent(run.runId)}`,
        );
        expect(detail.run.status).toBe('awaiting-decision');
        expect(detail.pending.map((entry) => entry.operationId)).toEqual([operationId]);

        phase('in-app Back after final reopen returns to the original chat');
        await page.getByRole('button', { name: 'Back', exact: true }).tap();
        await expectSoleChat();

        await page.evaluate(() => window.dispatchEvent(new Event('pagehide')));
        const persistedRoot = await page.evaluate(() => {
          const raw = localStorage.getItem('workspace_layout_v2');
          return raw ? (JSON.parse(raw) as { root?: unknown }).root : null;
        });
        expect(persistedRoot).toEqual(serializeWorkspaceLayout(layout).root);
      } finally {
        await touchContext.close();
      }
      assertNoBrowserErrors();
    },
  );
}, 180_000);

for (const combineToolUseMessages of [true, false]) {
  test(`desktop chat replaced by a run restores reading position and draft (combine ${combineToolUseMessages})`, async () => {
    await withChromiumFixture(
      `workflow-run-restore-reading-${combineToolUseMessages}`,
      async ({ page, integration, assertNoBrowserErrors }) => {
        const chatId = integration.newChatId();
        const prompt = (turn: number) =>
          Array.from({ length: 60 }, (_, line) =>
            `Synthetic scroll turn ${turn} paragraph ${line} content.`).join('\n\n');
        const first = await integration.client.startDirectChat({
          chatId, content: prompt(0), projectPath: integration.executionDirs.project,
          agent: integration.directAgents.openAi,
        });
        await integration.client.waitForTurnTerminal(chatId, first.turnId);
        for (const turn of [1, 2]) {
          const next = await integration.client.runDirectChat({
            chatId, content: prompt(turn), agent: integration.directAgents.openAi,
          });
          await integration.client.waitForTurnTerminal(chatId, next.turnId);
        }
        const otherChatId = await seedChat(integration, `Synthetic Side Chat ${combineToolUseMessages}`);
        const run = await launchInstantRun(integration, `Synthetic Reading Run ${combineToolUseMessages}`);
        const runSurfaceId = workflowRunSurface(run.runId).id;
        const sidebar = await openSeededDesktop(
          page, integration, twoChatLayout(chatId, otherChatId),
          { swapDraggedOpenChats: true, sidebarHideIdleDelegatedChats: false, combineToolUseMessages },
          chatId,
        );
        const feed = panelInWindow(page, MAIN, chatId).locator('[data-chat-scroll-viewport]');
        await expect(feed).toHaveAttribute('data-chat-pinned-to-bottom', 'true');
        const draftBox = page.locator(
          `[data-conversation-composer-host="${chatViewSurfaceId(MAIN)}"] textarea`,
        );
        const draftText = `Unsent draft across run replacement ${combineToolUseMessages}`;
        await draftBox.fill(draftText);
        await expect(draftBox).toHaveValue(draftText);
        await expect(draftBox).toBeFocused();

        await expect(feed).toHaveAttribute('aria-busy', 'false');
        await expect
          .poll(() =>
            feed.evaluate(
              (el) =>
                el.scrollHeight - el.clientHeight > 1000 &&
                Math.abs(el.scrollHeight - el.clientHeight - el.scrollTop) <= 1,
            ),
          )
          .toBe(true);
        await feed.hover();
        const wheelDistance = await feed.evaluate(
          (el) => (el.scrollHeight - el.clientHeight) * 0.5,
        );
        await page.mouse.wheel(0, -wheelDistance);
        await expect(feed).toHaveAttribute('data-chat-pinned-to-bottom', 'false');
        await expect
          .poll(() =>
            feed.evaluate(async (el) => {
              const before = el.scrollTop;
              await new Promise<void>((resolve) =>
                requestAnimationFrame(() => requestAnimationFrame(() => resolve())),
              );
              return Math.abs(el.scrollTop - before);
            }),
          )
          .toBe(0);
        const metrics = await feed.evaluate((el) => ({
          scrollTop: el.scrollTop, fromEnd: el.scrollHeight - el.clientHeight - el.scrollTop,
        }));
        expect(metrics.scrollTop).toBeGreaterThan(500);
        expect(metrics.fromEnd).toBeGreaterThan(500);
        const [anchor] = await sampleReadingPosition(feed, 1);
        if (!anchor?.rowId) throw new Error('Expected a visible transcript row before replacing the chat');
        expect(Math.abs(anchor.offset)).toBeGreaterThan(20);

        const expectReturned = async () => {
          await expect(panelInWindow(page, MAIN, chatId)).toBeVisible();
          await expect(runSurface(page, runSurfaceId)).not.toBeVisible();
          await expectChatRoute(page, chatId);
          await expect(feed).toHaveAttribute('data-chat-pinned-to-bottom', 'false');
          await expect(draftBox).toHaveValue(draftText);
          await expect(draftBox).toBeFocused();
          await expect
            .poll(
              async () =>
                (await sampleReadingPosition(feed, 6)).every(
                  (sample) =>
                    sample.rowId === anchor.rowId &&
                    Math.abs(sample.offset - anchor.offset) <= 2,
                ),
              {
                timeout: 15_000,
                message: `top visible row should stay ${anchor.rowId} within 2px of ${anchor.offset}px across 6 frames`,
              },
            )
            .toBe(true);
        };
        const runButton = sidebar.locator(`[data-sidebar-workflow-run="${run.runId}"]`);
        const openRun = async () => {
          await runButton.click();
          await expectRunRoute(page, run.runId);
          await expect(runSurface(page, runSurfaceId)).toBeVisible();
          await expect(chatPanel(chatId, page)).toHaveCount(0);
        };
        await openRun();
        await sidebar.locator(`[data-sidebar-virtual-row="${chatId}"] [data-slot="chat-summary-header"]`).click();
        await expectReturned();

        await openRun();
        await page.goBack();
        await expectReturned();
        assertNoBrowserErrors();
      },
    );
  }, 180_000);
}
