import { test } from 'bun:test';
import { expect } from 'playwright/test';
import type { Locator, Page } from 'playwright';
import type { WorkflowDefinition, WorkflowRun } from '../../../contract/workflow-types.js';
import {
  authenticateChromiumContext,
  withChromiumFixture,
} from '../../support/chromium-fixture.js';
import type { IntegrationFixture } from '../../support/integration-fixture.js';
import { seedLocalSettings } from '../../support/local-settings-seed.js';
import { dismissWorkflowSetup, runSurface } from '../../support/workflow-browser.js';
import {
  sidebarRun,
  singleFileWorkflowBundle,
  startWorkflowWithoutBypass,
  waitForRunDetail,
} from '../../support/workflow-runs.js';
import { canonicalWorkspaceSnapshot } from '../../../web/src/lib/workspace/canonical-layout.js';
import { serializeWorkspaceLayout } from '../../../web/src/lib/workspace/layout-schema.js';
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

function agentSource(integration: IntegrationFixture, name: string, prompt: string): string {
  const { agentId, provider } = integration.directAgents.openAi;
  const model = [
    `executor_id=${JSON.stringify(integration.client.executorId)}`,
    `agent_id=${JSON.stringify(agentId)}`,
    `model=${JSON.stringify(provider.model)}`,
    `provider_id=${JSON.stringify(provider.providerId)}`,
    `endpoint_id=${JSON.stringify(provider.endpointId)}`,
  ].join(', ');
  return `async def run(wf, inputs):
    return (await wf.start_chat_blocking(${JSON.stringify(prompt)}, name="write", model=create_model_spec(${model})))["text"]
workflow(name=${JSON.stringify(name)}, run=run)
`;
}

async function publishWorkflow(
  integration: IntegrationFixture,
  name: string,
  source: string,
): Promise<WorkflowDefinition> {
  return integration.client.post<WorkflowDefinition>('/api/v1/workflows/definitions/publish', {
    requestId: crypto.randomUUID(),
    definitionId: crypto.randomUUID(),
    name,
    bundle: singleFileWorkflowBundle(source),
  });
}

async function launchAgentRun(
  integration: IntegrationFixture,
  name: string,
  prompt: string,
): Promise<{ run: WorkflowRun; chatId: string }> {
  const definition = await publishWorkflow(
    integration,
    name,
    agentSource(integration, name, prompt),
  );
  const run = await startWorkflowWithoutBypass(integration.client, {
    source: {
      published: {
        definitionId: definition.definitionId,
        revision: definition.revision,
      },
    },
    inputs: {},
    budget: { maxLaunches: 1 },
    target: {
      executorId: integration.client.executorId,
      projectPath: integration.executionDirs.project,
      agentId: integration.directAgents.openAi.agentId,
    },
  });
  const detail = await waitForRunDetail(
    integration,
    run.runId,
    (candidate) => candidate.run.status === 'completed',
  );
  const chatId = detail.trace
    .flatMap((operation) => operation.attempts)
    .find((attempt) => attempt.chatId)?.chatId;
  if (!chatId) throw new Error(`Workflow run ${name} has no confirmed chat.`);
  return { run, chatId };
}

async function launchInstantRun(
  integration: IntegrationFixture,
  name: string,
): Promise<WorkflowRun> {
  const source = `async def run(wf, inputs):\n    return "synthetic"\nworkflow(name=${JSON.stringify(name)}, run=run)\n`;
  const definition = await publishWorkflow(integration, name, source);
  const run = await startWorkflowWithoutBypass(integration.client, {
    source: {
      published: {
        definitionId: definition.definitionId,
        revision: definition.revision,
      },
    },
    inputs: {},
    budget: { maxLaunches: 1 },
    target: {
      executorId: integration.client.executorId,
      projectPath: integration.executionDirs.project,
      agentId: 'shell',
    },
  });
  await waitForRunDetail(integration, run.runId, (detail) => detail.run.status === 'completed');
  return run;
}

async function seedChat(integration: IntegrationFixture, title: string): Promise<string> {
  const chatId = integration.newChatId();
  const started = await integration.client.startDirectChat({
    chatId,
    content: `Synthetic content for ${title}`,
    projectPath: integration.executionDirs.project,
    agent: integration.directAgents.openAi,
  });
  await integration.client.waitForTurnTerminal(chatId, started.turnId);
  await integration.client.updateSessionName(chatId, title);
  return chatId;
}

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
              if (!localStorage.getItem('workspace_layout_v2')) {
                localStorage.setItem('workspace_layout_v2', serialized);
              }
            } catch {}
          },
          JSON.stringify(serializeWorkspaceLayout(desktopLayout)),
        );
        const page = await touchContext.newPage();
        page.setDefaultTimeout(30_000);
        page.setDefaultNavigationTimeout(30_000);

        await page.goto(`${integration.garcon.baseUrl}/chat/${childChatId}`);
        await dismissWorkflowSetup(page);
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
