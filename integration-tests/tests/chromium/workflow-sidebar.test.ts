import { expect, test } from 'bun:test';
import { expect as browserExpect } from 'playwright/test';
import type {
  Locator, Page, WebSocket as BrowserWebSocket, WebSocketRoute,
} from 'playwright';
import type {
  WorkflowDefinition, WorkflowRun, WorkflowRunDetail, WorkflowRunResponse, WorkflowSidebarResponse,
} from '../../../contract/workflow-types.js';
import { withChromiumFixture } from '../../support/chromium-fixture.js';
import type { IntegrationFixture } from '../../support/integration-fixture.js';
import { seedLocalSettings } from '../../support/local-settings-seed.js';
import { dismissWorkflowSetup, openWorkflowLibrary, runSurface, selectTab } from '../../support/workflow-browser.js';
import { singleFileWorkflowBundle, startWorkflowWithoutBypass, waitForRunDetail } from '../../support/workflow-runs.js';

const BASE = '/api/v1/workflows';
const RUN_OPTIONS = { serverEnvironment: { GARCON_WORKFLOW_LIVE: '1' } };
const CHATS_DIALOG = { name: 'Chats', exact: true } as const;

function instantSource(name: string): string {
  return `async def run(wf, inputs):
    return "synthetic"
workflow(name=${JSON.stringify(name)}, run=run)
`;
}

function decisionSource(name: string): string {
  return `gate = user_decision(name="gate", prompt="Continue?", choices=[{"id": "continue"}])
async def run(wf, inputs):
    return (await wf.ask(gate, {}))["choice"]
workflow(name=${JSON.stringify(name)}, run=run)
`;
}

function agentSource(integration: IntegrationFixture, name: string, prompt: string): string {
  const { agentId, provider } = integration.directAgents.openAi;
  return `write = agent(name="write", prompt=${JSON.stringify(prompt)}, agent_id=${JSON.stringify(agentId)}, model=${JSON.stringify(provider.model)}, api_provider_id=${JSON.stringify(provider.providerId)}, model_endpoint_id=${JSON.stringify(provider.endpointId)})
async def run(wf, inputs):
    return (await wf.run(write, {}))["text"]
workflow(name=${JSON.stringify(name)}, run=run)
`;
}

async function publishWorkflow(
  integration: IntegrationFixture,
  name: string,
  source: string,
): Promise<WorkflowDefinition> {
  return integration.client.post<WorkflowDefinition>(`${BASE}/definitions/publish`, {
    requestId: crypto.randomUUID(),
    definitionId: crypto.randomUUID(),
    name,
    bundle: singleFileWorkflowBundle(source),
  });
}

async function launchWorkflow(
  integration: IntegrationFixture,
  definition: WorkflowDefinition,
  inputs: Record<string, string> = {},
  maxLaunches = 1,
  agentId = 'shell',
): Promise<WorkflowRun> {
  return startWorkflowWithoutBypass(integration.client, {
    source: { published: { definitionId: definition.definitionId, revision: definition.revision } },
    inputs,
    budget: { maxLaunches },
    target: {
      executorId: integration.client.executorId,
      projectPath: integration.executionDirs.project,
      agentId,
    },
  });
}

async function launchInstantRun(integration: IntegrationFixture, name: string): Promise<WorkflowRun> {
  const definition = await publishWorkflow(integration, name, instantSource(name));
  const run = await launchWorkflow(integration, definition);
  await waitForRunDetail(integration, run.runId, detail => detail.run.status === 'completed');
  return run;
}

async function launchDecisionRun(integration: IntegrationFixture, name: string): Promise<WorkflowRun> {
  const definition = await publishWorkflow(integration, name, decisionSource(name));
  const run = await launchWorkflow(integration, definition);
  await waitForRunDetail(
    integration,
    run.runId,
    detail => detail.run.status === 'awaiting-decision' && detail.pending.length === 1,
  );
  return run;
}

async function launchAgentRun(
  integration: IntegrationFixture,
  name: string,
  prompt: string,
): Promise<{ run: WorkflowRun; chatId: string }> {
  const definition = await publishWorkflow(integration, name, agentSource(integration, name, prompt));
  const run = await launchWorkflow(integration, definition, {}, 1, integration.directAgents.openAi.agentId);
  const detail = await waitForRunDetail(integration, run.runId, candidate => candidate.run.status === 'completed');
  const chatId = detail.trace.flatMap(operation => operation.attempts).find(attempt => attempt.chatId)?.chatId;
  if (!chatId) throw new Error(`Workflow run ${name} has no confirmed chat.`);
  return { run, chatId };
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

async function openSidebar(
  page: Page,
  integration: IntegrationFixture,
  path = '',
): Promise<Locator> {
  await page.goto(`${integration.garcon.baseUrl}${path}`);
  await dismissWorkflowSetup(page);
  const sidebar = page.locator('[data-workspace-chat-list]');
  await browserExpect(sidebar.locator('[data-sidebar-workflow-filter]')).toBeVisible();
  return sidebar;
}

async function selectFilter(sidebar: Locator, name: 'All' | 'Chats' | 'Workflows'): Promise<void> {
  const group = sidebar.locator('[data-sidebar-workflow-filter]');
  await group.locator('label').filter({ hasText: new RegExp(`^\\s*${name}\\s*$`) }).click();
  await browserExpect(group.getByRole('radio', { name, exact: true })).toBeChecked();
}

async function applySidebarSearch(sidebar: Locator, page: Page, query: string): Promise<void> {
  await sidebar.getByRole('button', { name: 'Search chats...', exact: true }).click();
  const dialog = page.getByRole('dialog', { name: 'Search chats...', exact: true });
  const input = dialog.getByRole('textbox');
  await input.fill(query);
  await input.press('Enter');
  await browserExpect(dialog).toHaveCount(0);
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

async function expectNoChatOperations(page: Page, sidebar: Locator, runId: string): Promise<void> {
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
  await row.locator(`[data-sidebar-workflow-run="${runId}"]`).click({ button: 'right' });
  await browserExpect(page.getByRole('menu')).toHaveCount(0);
}

async function sidebarRowOrder(sidebar: Locator): Promise<string[]> {
  return sidebar.locator('[data-sidebar-virtual-list] [data-sidebar-virtual-item]').evaluateAll((items) =>
    items.map((item) => {
      const chat = item.querySelector('[data-sidebar-virtual-row]');
      if (chat) return `chat:${chat.getAttribute('data-sidebar-virtual-row')}`;
      const workflow = item.querySelector('[data-sidebar-workflow-key]');
      if (workflow) return `workflow:${workflow.getAttribute('data-sidebar-workflow-key')}`;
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
      const chat = item.querySelector<HTMLElement>('[data-sidebar-virtual-row]');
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
    for (const row of viewport.querySelectorAll<HTMLElement>('[data-sidebar-virtual-row]')) {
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

test('sidebar mixed chats and workflow runs filter, navigate, and keep chat operations off runs', async () => {
  await withChromiumFixture('workflow-sidebar-mixed', async ({ page, integration, assertNoBrowserErrors }, phase) => {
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

    phase('rendering mixed rows and filter controls');
    const sidebar = await openSidebar(page, integration, `/chat/${chatAlpha}`);
    await browserExpect(sidebar.getByRole('group', { name: 'Sidebar filter', exact: true })).toBeVisible();
    await browserExpect(chatRow(sidebar, chatAlpha)).toBeVisible();
    await browserExpect(chatRow(sidebar, chatBeta)).toBeVisible();
    await browserExpect(workflowRow(sidebar, doneRun.runId)).toBeVisible();
    await browserExpect(workflowRow(sidebar, decisionRun.runId)).toBeVisible();
    await browserExpect(workflowRow(sidebar, linked.run.runId)).toBeVisible();
    await browserExpect(workflowRow(sidebar, pinned.run.runId)).toBeVisible();
    await browserExpect(
      workflowRow(sidebar, decisionRun.runId).locator('[data-sidebar-workflow-attention="awaitingDecision"]'),
    ).toContainText('1 awaiting decision');
    const doneButton = workflowRow(sidebar, doneRun.runId).locator(
      `[data-sidebar-workflow-run="${doneRun.runId}"]`,
    );
    await browserExpect(doneButton).toHaveAccessibleName(/Completed/);
    await browserExpect(doneButton).toHaveAccessibleName(/Manual/);

    phase('checking run rows expose no chat operations');
    for (const run of [doneRun, decisionRun, linked.run, pinned.run]) {
      await expectNoChatOperations(page, sidebar, run.runId);
    }

    phase('checking disclosure and keyboard controls');
    const disclosure = workflowRow(sidebar, linked.run.runId).locator(
      `[data-sidebar-workflow-disclosure="run:${linked.run.runId}"]`,
    );
    await browserExpect(disclosure).toHaveAttribute('aria-expanded', 'false');
    await browserExpect(chatRow(sidebar, linked.chatId)).toHaveCount(0);
    await disclosure.click();
    await browserExpect(disclosure).toHaveAttribute('aria-expanded', 'true');
    await browserExpect(chatRow(sidebar, linked.chatId)).toBeVisible();
    await disclosure.focus();
    await page.keyboard.press('ArrowLeft');
    await browserExpect(disclosure).toHaveAttribute('aria-expanded', 'false');
    await page.keyboard.press('ArrowRight');
    await browserExpect(disclosure).toHaveAttribute('aria-expanded', 'true');
    await browserExpect(chatRow(sidebar, linked.chatId)).toBeVisible();

    phase('checking All, Chats and Workflows filters');
    await browserExpect(sidebar.locator('[data-sidebar-workflow-filter-option="all"]')).toBeChecked();
    await selectFilter(sidebar, 'Chats');
    await browserExpect(sidebar.locator('[data-sidebar-workflow-key]')).toHaveCount(0);
    for (const chatId of [chatAlpha, chatBeta, linked.chatId, pinned.chatId]) {
      await browserExpect(chatRow(sidebar, chatId)).toBeVisible();
    }
    await selectFilter(sidebar, 'Workflows');
    await browserExpect(workflowRow(sidebar, linked.run.runId)).toBeVisible();
    await browserExpect(workflowRow(sidebar, pinned.run.runId)).toBeVisible();
    await browserExpect(chatRow(sidebar, chatAlpha)).toHaveCount(0);
    await browserExpect(chatRow(sidebar, chatBeta)).toHaveCount(0);
    await browserExpect(
      workflowRow(sidebar, pinned.run.runId).locator(`[data-sidebar-workflow-jump-chat="${pinned.chatId}"]`),
    ).toBeVisible();
    await selectFilter(sidebar, 'All');
    await browserExpect(chatRow(sidebar, chatAlpha)).toBeVisible();
    await browserExpect(workflowRow(sidebar, doneRun.runId)).toBeVisible();

    phase('checking chat, run and jump navigation');
    await chatRow(sidebar, chatBeta).locator('[data-slot="chat-summary-header"]').click();
    await browserExpect(page).toHaveURL(new RegExp(`/chat/${chatBeta}$`));
    await browserExpect(chatRow(sidebar, chatBeta).locator('[aria-current="page"]')).toHaveCount(1);
    await browserExpect(page.locator('[data-composer] textarea')).toBeVisible();
    await workflowRow(sidebar, linked.run.runId).locator(`[data-sidebar-workflow-run="${linked.run.runId}"]`).click();
    await browserExpect(runSurface(page, `workflow-run:${linked.run.runId}`)).toBeVisible();
    await browserExpect(workflowRow(sidebar, linked.run.runId)).toHaveAttribute('data-sidebar-workflow-selected', 'true');
    await browserExpect(page).toHaveURL(new RegExp(`/chat/${chatBeta}$`));
    await chatRow(sidebar, chatAlpha).locator('[data-slot="chat-summary-header"]').click();
    await browserExpect(page).toHaveURL(new RegExp(`/chat/${chatAlpha}$`));
    await workflowRow(sidebar, pinned.run.runId).locator(`[data-sidebar-workflow-jump-chat="${pinned.chatId}"]`).click();
    await browserExpect(page).toHaveURL(new RegExp(`/chat/${pinned.chatId}$`));
    await browserExpect(chatRow(sidebar, pinned.chatId).locator('[aria-current="page"]')).toHaveCount(1);
    await browserExpect(runSurface(page, `workflow-run:${pinned.run.runId}`)).toHaveCount(0);
    await chatRow(sidebar, linked.chatId).locator('[data-slot="chat-summary-header"]').click();
    await browserExpect(page).toHaveURL(new RegExp(`/chat/${linked.chatId}$`));
    await browserExpect(page.locator('[data-composer] textarea')).toBeVisible();

    phase('checking local run search and chat-only filtering');
    await applySidebarSearch(sidebar, page, 'Synthetic Release');
    await browserExpect(workflowRow(sidebar, doneRun.runId)).toBeVisible();
    await browserExpect(workflowRow(sidebar, decisionRun.runId)).toHaveCount(0);
    await browserExpect(workflowRow(sidebar, linked.run.runId)).toHaveCount(0);
    await clearSidebarSearch(sidebar);
    await applySidebarSearch(sidebar, page, 'Synthetic Linked Chat');
    await browserExpect(workflowRow(sidebar, linked.run.runId)).toBeVisible();
    await browserExpect(chatRow(sidebar, linked.chatId)).toBeVisible();
    await browserExpect(workflowRow(sidebar, doneRun.runId)).toHaveCount(0);
    await clearSidebarSearch(sidebar);
    await applySidebarSearch(sidebar, page, 'title:beta');
    await browserExpect(sidebar.locator('[data-sidebar-workflow-key]')).toHaveCount(0);
    await browserExpect(chatRow(sidebar, chatBeta)).toBeVisible();
    await browserExpect(chatRow(sidebar, chatAlpha)).toHaveCount(0);
    await clearSidebarSearch(sidebar);
    await browserExpect(workflowRow(sidebar, doneRun.runId)).toBeVisible();

    phase('stopping the waiting run from its detail only');
    await workflowRow(sidebar, decisionRun.runId).locator(`[data-sidebar-workflow-run="${decisionRun.runId}"]`).click();
    const decisionSurface = runSurface(page, `workflow-run:${decisionRun.runId}`);
    await browserExpect(decisionSurface).toBeVisible();
    await browserExpect(decisionSurface.locator('[data-workflow-stop]')).toBeEnabled();
    await decisionSurface.locator('[data-workflow-stop]').click();
    const stopDialog = page.getByRole('dialog', { name: 'Stop this run?' });
    await browserExpect(stopDialog).toBeVisible();
    const [stopReply] = await Promise.all([
      page.waitForResponse(
        response => new URL(response.url()).pathname === `${BASE}/runs/stop` && response.request().method() === 'POST',
      ),
      stopDialog.getByRole('button', { name: 'Stop', exact: true }).click(),
    ]);
    expect(stopReply.ok()).toBe(true);
    await browserExpect(decisionSurface.locator('[data-workflow-run-status]')).toHaveAttribute(
      'data-workflow-run-status',
      'stopped',
    );
    await browserExpect(
      workflowRow(sidebar, decisionRun.runId).locator(
        `[data-sidebar-workflow-run="${decisionRun.runId}"]`,
      ),
    ).toHaveAccessibleName(/Stopped/);
    await browserExpect(
      workflowRow(sidebar, decisionRun.runId).locator('[data-sidebar-workflow-attention="awaitingDecision"]'),
    ).toHaveCount(0);
    await expectNoChatOperations(page, sidebar, decisionRun.runId);
    assertNoBrowserErrors();
  }, undefined, RUN_OPTIONS);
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
    let sidebarRequests = 0;
    page.on('request', (request) => {
      if (new URL(request.url()).pathname === `${BASE}/runs/sidebar`) sidebarRequests += 1;
    });
    const sidebar = await openSidebar(page, integration, `/chat/${chats[0]}`);
    await browserExpect(workflowRow(sidebar, baselineRun.runId)).toBeVisible();
    await browserExpect.poll(() => sidebarRequests).toBeGreaterThan(0);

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
    const requestsBeforeInsert = sidebarRequests;
    const invalidationsBefore = await page.evaluate(
      () => (window as typeof window & { __workflowInvalidations?: number[] }).__workflowInvalidations?.length ?? 0,
    );
    const insertedRun = await launchInstantRun(integration, 'Synthetic Inserted Run');
    await browserExpect.poll(() => sidebarRequests).toBeGreaterThan(requestsBeforeInsert);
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
    let peerRequests = 0;
    peer.on('request', (request) => {
      if (new URL(request.url()).pathname === `${BASE}/runs/sidebar`) peerRequests += 1;
    });
    await peer.goto(`${integration.garcon.baseUrl}/chat/${targetChatId}`);
    await dismissWorkflowSetup(peer);
    const peerSidebar = peer.locator('[data-workspace-chat-list]');
    await browserExpect(peerSidebar.locator('[data-sidebar-workflow-filter]')).toBeVisible();
    await browserExpect(workflowRow(peerSidebar, insertedRun.runId)).toBeVisible();
    await browserExpect.poll(() => peerRequests).toBeGreaterThan(0);
    const pageRequestsBefore = sidebarRequests;
    const peerRequestsBefore = peerRequests;
    const sharedRun = await launchInstantRun(integration, 'Synthetic Companion Run');
    await browserExpect.poll(() => sidebarRequests).toBeGreaterThan(pageRequestsBefore);
    await browserExpect.poll(() => peerRequests).toBeGreaterThan(peerRequestsBefore);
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
    await browserExpect(workflowRow(sidebar, sharedRun.runId)).toHaveCount(0);
    await browserExpect(workflowRow(peerSidebar, sharedRun.runId)).toHaveCount(0);
    const archived = await integration.client.get<WorkflowRunDetail>(
      `${BASE}/runs/detail?runId=${encodeURIComponent(sharedRun.runId)}`,
    );
    expect(archived.run.archived).toBe(true);
    const remainingChats = (await integration.client.listChats()).sessions.map(session => session.id);
    for (const chatId of chats) expect(remainingChats).toContain(chatId);
    expect(remainingChats).toContain(targetChatId);
    await peer.close();
    assertNoBrowserErrors();
  }, undefined, RUN_OPTIONS);
}, 180_000);

test('sidebar and visible Library recover missed workflow revisions after reconnect', async () => {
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
    let sidebarRequests = 0;
    let runListRequests = 0;
    page.on('request', (request) => {
      const pathname = new URL(request.url()).pathname;
      if (pathname === `${BASE}/runs/sidebar`) sidebarRequests += 1;
      if (pathname === `${BASE}/runs` && request.method() === 'GET') runListRequests += 1;
    });
    const sidebar = await openSidebar(page, integration, `/chat/${chatId}`);
    await browserExpect(workflowRow(sidebar, initialRun.runId)).toBeVisible();
    if (!firstSocket || !browserSocket) throw new Error('The browser WebSocket did not connect.');
    const chatSurfaceId = await page
      .locator('[data-workspace-window-current="true"]')
      .getAttribute('data-workspace-window-active-surface');
    if (!chatSurfaceId) throw new Error('The chat workspace surface is unavailable.');
    const composer = page.locator('[data-composer] textarea').first();
    await composer.click();
    await page.keyboard.type('Synthetic reconnect draft');
    await browserExpect(composer).toHaveValue('Synthetic reconnect draft');

    phase('opening the Library and dropping the socket');
    const library = await openWorkflowLibrary(page);
    await browserExpect(library.locator(`[data-workflow-library-run="${initialRun.runId}"]`)).toBeVisible();
    allowReconnect = false;
    dropFirstSocketMessages = true;
    const closed = new Promise<void>(resolve => browserSocket!.once('close', () => resolve()));
    firstSocket.close({ code: 1000, reason: 'Synthetic reconnect' });
    await closed;
    const requestsBeforeMissed = sidebarRequests;
    const runListRequestsBeforeMissed = runListRequests;

    phase('creating and archiving runs while disconnected');
    const missedRun = await launchInstantRun(integration, 'Synthetic Missed Run');
    const archived = await integration.client.post<WorkflowRunResponse>(`${BASE}/runs/archive`, {
      requestId: crypto.randomUUID(),
      runId: initialRun.runId,
    });
    expect(archived.run.archived).toBe(true);
    await settleFrames(page);
    expect(sidebarRequests).toBe(requestsBeforeMissed);
    expect(runListRequests).toBe(runListRequestsBeforeMissed);
    await browserExpect(workflowRow(sidebar, missedRun.runId)).toHaveCount(0);
    await browserExpect(library.locator(`[data-workflow-library-run="${initialRun.runId}"]`)).toBeVisible();
    await browserExpect(library.locator(`[data-workflow-library-run="${missedRun.runId}"]`)).toHaveCount(0);

    phase('reconnecting and refreshing the sidebar and visible Library');
    allowReconnect = true;
    await browserExpect.poll(() => sidebarRequests, { timeout: 20_000 }).toBeGreaterThan(requestsBeforeMissed);
    await browserExpect(workflowRow(sidebar, missedRun.runId)).toBeVisible({ timeout: 20_000 });
    await browserExpect(workflowRow(sidebar, initialRun.runId)).toHaveCount(0);
    await browserExpect.poll(() => runListRequests, { timeout: 20_000 }).toBeGreaterThan(runListRequestsBeforeMissed);
    await browserExpect(library.locator(`[data-workflow-library-run="${initialRun.runId}"]`)).toHaveCount(0);
    await browserExpect(library.locator(`[data-workflow-library-run="${missedRun.runId}"]`)).toBeVisible();
    await browserExpect(library).toBeVisible();
    await browserExpect(page).toHaveURL(new RegExp(`/chat/${chatId}$`));
    await selectTab(page, chatSurfaceId);
    await browserExpect(page).toHaveURL(new RegExp(`/chat/${chatId}$`));
    await browserExpect(composer).toHaveValue('Synthetic reconnect draft');
    await browserExpect(chatRow(sidebar, chatId).locator('[aria-current="page"]')).toHaveCount(1);
    assertNoBrowserErrors();
  }, undefined, RUN_OPTIONS);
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
    await browserExpect(chatRow(sidebar, delegated.chatId)).toHaveCount(0);
    await browserExpect(chatRow(sidebar, runChild)).toHaveCount(0);
    const disclosure = workflowRow(sidebar, delegated.run.runId).locator(
      `[data-sidebar-workflow-disclosure="run:${delegated.run.runId}"]`,
    );
    await browserExpect(disclosure).toHaveAttribute('aria-expanded', 'false');
    await disclosure.click();
    await browserExpect(disclosure).toHaveAttribute('aria-expanded', 'true');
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
    await disclosure.click();
    await browserExpect(disclosure).toHaveAttribute('aria-expanded', 'false');
    await browserExpect(chatRow(sidebar, delegated.chatId)).toHaveCount(0);
    await browserExpect(chatRow(sidebar, runChild)).toHaveCount(0);
    await browserExpect(chatRow(sidebar, otherRoot)).toBeVisible();
    await disclosure.click();
    await browserExpect(disclosure).toHaveAttribute('aria-expanded', 'true');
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

    phase('checking delegated projections across filters');
    await selectFilter(sidebar, 'Workflows');
    await browserExpect(workflowRow(sidebar, delegated.run.runId)).toBeVisible();
    await browserExpect(workflowRow(sidebar, childLinked.run.runId)).toBeVisible();
    await browserExpect(chatRow(sidebar, otherRoot)).toHaveCount(0);
    await selectFilter(sidebar, 'Chats');
    await browserExpect(sidebar.locator('[data-sidebar-workflow-key]')).toHaveCount(0);
    await browserExpect(chatRow(sidebar, otherRoot)).toBeVisible();
    await browserExpect(chatRow(sidebar, childLinked.chatId)).toBeVisible();
    expect(await sidebarRowDepth(sidebar, otherRootKey)).toBe(0);
    expect(await sidebarRowDepth(sidebar, linkedChildKey)).toBe(1);
    await browserExpect(chatRow(sidebar, delegated.chatId)).toBeVisible();
    await browserExpect(chatRow(sidebar, runChild)).toBeVisible();
    expect(await sidebarRowDepth(sidebar, parentKey)).toBe(0);
    expect(await sidebarRowDepth(sidebar, childKey)).toBe(1);
    assertNoBrowserErrors();
  }, undefined, RUN_OPTIONS);
}, 180_000);

test('sidebar workflow rows stay usable in compact and mobile layouts', async () => {
  await withChromiumFixture('workflow-sidebar-compact-mobile', async ({ page, integration, assertNoBrowserErrors }, phase) => {
    await page.addInitScript(seedLocalSettings, { sidebarChatItemLayout: 'compact' });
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
    const compactBounds = await compactRun.boundingBox();
    expect(Math.round(compactBounds?.height ?? 0)).toBe(62);
    const compactFit = await compactRun.evaluate((element) => {
      const panel = element.closest('[data-workspace-chat-list-panel]')?.getBoundingClientRect();
      const rect = element.getBoundingClientRect();
      return {
        fits: !panel || (rect.left >= panel.left - 1 && rect.right <= panel.right + 1),
        scroll: element.scrollWidth <= element.clientWidth + 1,
      };
    });
    expect(compactFit).toEqual({ fits: true, scroll: true });

    phase('checking the mobile drawer, filters and navigation');
    await page.setViewportSize({ width: 390, height: 844 });
    await browserExpect(page.locator('.mobile-shell')).toHaveCount(1);
    await page.getByRole('button', { name: 'Menu', exact: true }).click();
    const drawer = page.getByRole('dialog', CHATS_DIALOG);
    await browserExpect(drawer).toBeVisible();
    const mobileSidebar = drawer;
    await browserExpect(mobileSidebar.locator('[data-sidebar-workflow-filter]')).toBeVisible();
    await browserExpect(workflowRow(mobileSidebar, doneRun.runId)).toBeVisible();
    await browserExpect(workflowRow(mobileSidebar, linked.run.runId)).toBeVisible();
    const mobileFit = await workflowRow(mobileSidebar, doneRun.runId).evaluate((element) => {
      const panel = element.closest('[data-workspace-chat-list]')?.getBoundingClientRect();
      const rect = element.getBoundingClientRect();
      return {
        fits: !panel || (rect.left >= panel.left - 1 && rect.right <= panel.right + 1),
        scroll: element.scrollWidth <= element.clientWidth + 1,
      };
    });
    expect(mobileFit).toEqual({ fits: true, scroll: true });
    const mobileDisclosure = workflowRow(mobileSidebar, linked.run.runId).locator(
      `[data-sidebar-workflow-disclosure="run:${linked.run.runId}"]`,
    );
    await browserExpect(mobileDisclosure).toHaveAttribute('aria-expanded', 'false');
    await mobileDisclosure.click();
    await browserExpect(mobileDisclosure).toHaveAttribute('aria-expanded', 'true');
    await mobileDisclosure.click();
    await browserExpect(mobileDisclosure).toHaveAttribute('aria-expanded', 'false');
    await selectFilter(mobileSidebar, 'Workflows');
    await browserExpect(workflowRow(mobileSidebar, doneRun.runId)).toBeVisible();
    await browserExpect(chatRow(mobileSidebar, chatId)).toHaveCount(0);
    await selectFilter(mobileSidebar, 'Chats');
    await browserExpect(mobileSidebar.locator('[data-sidebar-workflow-key]')).toHaveCount(0);
    await browserExpect(chatRow(mobileSidebar, chatId)).toBeVisible();
    await selectFilter(mobileSidebar, 'All');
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
  }, undefined, RUN_OPTIONS);
}, 180_000);

test('a run-only workspace lists workflow runs and opens the library', async () => {
  await withChromiumFixture('workflow-sidebar-run-only', async ({ page, integration, assertNoBrowserErrors }, phase) => {
    await page.addInitScript(seedLocalSettings, { sidebarSortMode: 'manual' });
    const definition = await publishWorkflow(
      integration,
      'Synthetic Terminal Run',
      instantSource('Synthetic Terminal Run'),
    );
    for (let index = 0; index < 51; index += 1) {
      const run = await launchWorkflow(integration, definition);
      await waitForRunDetail(integration, run.runId, detail => detail.run.status === 'completed');
    }
    const snapshot = await integration.client.get<WorkflowSidebarResponse>(`${BASE}/runs/sidebar`);
    expect(snapshot.runs).toHaveLength(50);
    expect(snapshot.hasMoreTerminal).toBe(true);

    phase('opening the empty-chat workspace');
    const sidebar = await openSidebar(page, integration);
    await browserExpect(sidebar.locator('[data-sidebar-workflow-band]')).toBeVisible();
    await browserExpect(sidebar.locator('[data-sidebar-workflow-library-link]')).toBeVisible();
    await browserExpect(sidebar.locator('[data-sidebar-workflow-run]').first()).toBeVisible();
    await browserExpect(page.getByRole('heading', { name: 'No chats yet', exact: true })).toHaveCount(0);

    phase('collapsing and expanding the runs band');
    const band = sidebar.locator('[data-sidebar-workflow-band]');
    await browserExpect(band).toHaveAttribute('aria-expanded', 'true');
    await band.click();
    await browserExpect(band).toHaveAttribute('aria-expanded', 'false');
    await browserExpect(sidebar.locator('[data-sidebar-workflow-run]')).toHaveCount(0);
    await band.click();
    await browserExpect(band).toHaveAttribute('aria-expanded', 'true');
    await browserExpect(sidebar.locator('[data-sidebar-workflow-run]').first()).toBeVisible();

    phase('checking Chats empty state and returning to All');
    await selectFilter(sidebar, 'Chats');
    await browserExpect(sidebar.locator('[data-sidebar-workflow-run]')).toHaveCount(0);
    await browserExpect(page.getByRole('heading', { name: 'No chats yet', exact: true })).toBeVisible();
    await selectFilter(sidebar, 'All');
    await browserExpect(sidebar.locator('[data-sidebar-workflow-band]')).toBeVisible();

    phase('opening the library from the partial-history link');
    await sidebar.locator('[data-sidebar-workflow-library-link]').click();
    await browserExpect(page.locator('[data-workflow-library]')).toBeVisible();
    assertNoBrowserErrors();
  }, undefined, RUN_OPTIONS);
}, 180_000);

test('sidebar reports workflow load failure and retries', async () => {
  await withChromiumFixture('workflow-sidebar-retry', async ({ page, integration, withExpectedConsoleErrors, assertNoBrowserErrors }, phase) => {
    const firstRun = await launchInstantRun(integration, 'Synthetic Retry First');
    let failMode = true;
    await page.route('**/api/v1/workflows/runs/sidebar', async (route) => {
      if (!failMode) return route.continue();
      await route.fulfill({
        status: 503,
        contentType: 'application/json',
        body: JSON.stringify({ errorCode: 'WORKFLOW_STORAGE_UNAVAILABLE' }),
      });
    });
    await withExpectedConsoleErrors(
      ['Failed to load resource: the server responded with a status of 503 (Service Unavailable)'],
      async () => {
        phase('retrying the initial failed load');
        const sidebar = await openSidebar(page, integration);
        await browserExpect(sidebar.locator('[data-sidebar-workflow-status="failed"]')).toBeVisible();
        failMode = false;
        await sidebar.locator('[data-sidebar-workflow-retry]').click();
        await browserExpect(workflowRow(sidebar, firstRun.runId)).toBeVisible();

        phase('retrying a failed refresh while keeping the last good snapshot');
        failMode = true;
        const secondRun = await launchInstantRun(integration, 'Synthetic Retry Second');
        await browserExpect(
          sidebar.locator('[data-slot="sidebar-workflow-status"][data-sidebar-workflow-status="failed"]'),
        ).toBeVisible();
        await browserExpect(workflowRow(sidebar, firstRun.runId)).toBeVisible();
        await browserExpect(workflowRow(sidebar, secondRun.runId)).toHaveCount(0);
        failMode = false;
        await sidebar.locator('[data-sidebar-workflow-retry]').click();
        await browserExpect(workflowRow(sidebar, secondRun.runId)).toBeVisible();
        await browserExpect(sidebar.locator('[data-slot="sidebar-workflow-status"]')).toHaveCount(0);
      },
    );
    assertNoBrowserErrors();
  }, undefined, RUN_OPTIONS);
}, 180_000);
