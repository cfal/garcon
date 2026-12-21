import type { Locator, Page, Route } from 'playwright';
import { expect } from 'playwright/test';
import { collapseCanonicalFilesWindow } from './chromium-workspace.js';
import type { IntegrationFixture } from './integration-fixture.js';
import type {
  WorkflowCause,
  WorkflowChatTurnResult,
  WorkflowControllerCapability,
  WorkflowDefinition,
  WorkflowPreviewRequest,
  WorkflowPreviewResponse,
  WorkflowSimulateRequest,
  WorkflowSimulateResponse,
  WorkflowTraceOperation,
  WorkflowValidateRequest,
  WorkflowValidateResponse,
} from '../../contract/workflow-types.js';

export const REVIEW_LOOP_NODES = ['op-write', 'op-review-1', 'op-fix-1', 'op-review-2', 'op-fix-2', 'op-review-3'];
const SYNTHETIC_DIGEST = `sha256:${'1'.repeat(64)}`;

export interface Point { x: number; y: number }
export interface PaintedGraph { nodes: Record<string, Point>; transform: string }

export const WORKFLOW_CONTROLLER_CAPABILITIES: readonly WorkflowControllerCapability[] = [
  'listChats', 'captureCheckpoint', 'searchTranscripts', 'readChat',
  'resumeAgent', 'stopAgent', 'ticketRead', 'ticketWrite', 'schedulePrompt',
];

export function syntheticChatTurn(step: string, text: string): WorkflowChatTurnResult {
  return {
    kind: 'chat', chatId: `sim:${step}:1`, turnId: `sim-turn:${step}:1`, delivery: 'started',
    status: 'completed', error: null, text, checkpoint: `sim-turn:${step}:1:checkpoint`,
  };
}

function operation(
  id: string,
  kind: WorkflowTraceOperation['kind'],
  actionId: string,
  occurrence: number,
  causes: WorkflowCause[],
  extra: Partial<WorkflowTraceOperation> = {},
): WorkflowTraceOperation {
  return {
    id, kind, branchPath: [], actionId, occurrence, status: 'completed', data: {}, attempts: [], causes,
    source: { bundleDigest: SYNTHETIC_DIGEST, relativeFile: 'main.py', line: 1 },
    ...extra,
  };
}

function reviewed(step: string, text: string): Pick<WorkflowTraceOperation, 'result' | 'turn'> {
  const result = syntheticChatTurn(step, text);
  return { result, turn: result };
}

function reviewLoopTrace(): WorkflowTraceOperation[] {
  return [
    operation('op-write', 'agent', 'write', 1, [{ kind: 'entry' }], {
      data: { topic: 'Synthetic topic' }, ...reviewed('write', 'Synthetic draft A'),
    }),
    operation('op-review-1', 'user_decision', 'review', 1, [{ kind: 'completion', operationId: 'op-write' }], {
      data: { feedback: 'Synthetic feedback one' }, result: { choice: 'changes_requested', feedback: 'Synthetic feedback one' },
    }),
    operation('op-fix-1', 'fork', 'fix', 1, [{ kind: 'choice', operationId: 'op-review-1', choiceId: 'changes_requested' }], {
      forkFrom: 'op-write', ...reviewed('fix-1', 'Synthetic draft B'),
    }),
    operation('op-review-2', 'user_decision', 'review', 2, [{ kind: 'completion', operationId: 'op-fix-1' }], {
      data: { feedback: 'Synthetic feedback two' }, result: { choice: 'changes_requested', feedback: 'Synthetic feedback two' },
    }),
    operation('op-fix-2', 'fork', 'fix', 2, [{ kind: 'choice', operationId: 'op-review-2', choiceId: 'changes_requested' }], {
      forkFrom: 'op-fix-1', ...reviewed('fix-2', 'Synthetic draft C'),
    }),
    operation('op-review-3', 'user_decision', 'review', 3, [{ kind: 'completion', operationId: 'op-fix-2' }], {
      result: { choice: 'approved' },
    }),
  ];
}

async function fulfillJson(route: Route, body: unknown): Promise<void> {
  await route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify(body) });
}

export interface AuthoringMock {
  simulations(): number;
  holdNextSimulation(): () => void;
}

export async function mockWorkflowAuthoring(page: Page): Promise<AuthoringMock> {
  let simulations = 0;
  let held: Promise<void> | null = null;
  await page.route('**/api/v1/workflows/validate', async (route) => {
    const request = route.request().postDataJSON() as WorkflowValidateRequest;
    const response: WorkflowValidateResponse = {
      draftRevision: request.draftRevision, bundleDigest: SYNTHETIC_DIGEST, diagnostics: [],
      program: { name: 'Synthetic review', inputs: {}, actions: [] },
    };
    await fulfillJson(route, response);
  });
  await page.route('**/api/v1/workflows/simulate', async (route) => {
    simulations += 1;
    const request = route.request().postDataJSON() as WorkflowSimulateRequest;
    const wait = held;
    held = null;
    if (wait) await wait;
    const response: WorkflowSimulateResponse = {
      kind: 'simulation', draftRevision: request.draftRevision, bundleDigest: SYNTHETIC_DIGEST,
      scenarioDigest: `sha256:${'2'.repeat(64)}`, status: 'completed', pending: [], trace: reviewLoopTrace(),
      diagnostics: [], unusedFixtures: [], truncated: false, result: syntheticChatTurn('fix-2', 'Synthetic draft C'),
    };
    await fulfillJson(route, response).catch(() => {});
  });
  return {
    simulations: () => simulations,
    holdNextSimulation() {
      let release!: () => void;
      held = new Promise<void>((resolve) => { release = resolve; });
      return release;
    },
  };
}

export async function surfaceIds(page: Page, selector: string, attribute: string): Promise<string[]> {
  return page.locator(selector).evaluateAll((elements, name) =>
    elements.map((element) => element.getAttribute(name) ?? ''), attribute);
}

export async function openWorkflowLibrary(page: Page): Promise<Locator> {
  await page.getByRole('button', { name: 'More actions', exact: true }).click();
  await page.getByRole('menuitem', { name: 'Workflows', exact: true }).click();
  const library = page.locator('[data-workflow-library]').filter({ visible: true });
  await expect(library).toBeVisible();
  return library;
}

export async function saveLibraryCopy(page: Page, action: 'Import' | 'Duplicate', name: string): Promise<WorkflowDefinition> {
  const dialog = page.getByRole('dialog', { name: action, exact: true });
  await dialog.getByLabel('Name', { exact: true }).fill(name);
  const [reply] = await Promise.all([
    page.waitForResponse(response => new URL(response.url()).pathname === '/api/v1/workflows/definitions/publish'),
    dialog.locator('[data-workflow-save-submit]').click(),
  ]);
  expect(reply.ok(), await reply.text()).toBe(true);
  await expect(dialog).toHaveCount(0);
  return reply.json();
}

export function savedRow(library: Locator, definitionId: string): Locator {
  return library.getByRole('listitem').filter({ has: library.page().locator(`[data-workflow-library-definition="${definitionId}"]`) });
}

interface WorkflowPickerChoice {
  agent: RegExp;
  provider: string;
  model: string;
}

export async function chooseWorkflowModel(field: Locator, choice: WorkflowPickerChoice, executorId?: string): Promise<void> {
  if (executorId) await selectFieldExecutor(field, executorId);
  const trigger = field.locator('[data-slot="model-selector-trigger"]');
  await trigger.click();
  const picker = field.page().locator('[data-slot="model-selector-columns"]');
  await picker.getByRole('button', { name: choice.agent }).click();
  await picker.getByRole('button', { name: choice.provider, exact: true }).click();
  await picker.getByRole('option', { name: choice.model, exact: true }).click();
  const effort = picker.getByRole('button', { name: /^Default Provider default effort/ });
  if (await effort.isVisible()) await effort.click();
  await expect(picker).toBeHidden();
  await expect(trigger).toContainText(choice.model);
}

export function launchDefaults(launch: Locator): Locator {
  return launch.locator('details').filter({ has: launch.page().locator('[data-workflow-preview]') });
}

export async function openLaunchDefaults(launch: Locator): Promise<Locator> {
  const details = launchDefaults(launch);
  await expect(details).toBeVisible();
  const opened = () => details.evaluate(element => (element as HTMLDetailsElement).open);
  if (!await opened()) await details.locator(':scope > summary').click();
  await expect.poll(opened).toBe(true);
  return details;
}

export async function selectLaunchExecutor(launch: Locator, executorId?: string): Promise<void> {
  const executor = launch.locator('[data-workflow-launch-executor]');
  if (await executor.count()) {
    await expect(executor).toBeVisible();
    if (executorId) {
      await executor.selectOption(executorId);
      await expect(executor).toHaveValue(executorId);
    }
  } else {
    if (executorId) expect(executorId).toBe('local');
    await expect(launch.locator('[data-workflow-launch-context]')).toContainText('· Local');
  }
}

export function launchInputs(scope: Locator): Locator {
  return scope.locator('[data-workflow-launch-inputs]');
}

export function modelInput(scope: Locator, name: string): Locator {
  return scope.locator(`[data-workflow-model-input="${name}"]`);
}

export function projectInput(scope: Locator, name: string): Locator {
  return scope.locator(`[data-workflow-project-input="${name}"]`);
}

export async function selectFieldExecutor(field: Locator, executorId: string): Promise<void> {
  const executor = field.getByRole('combobox', { name: 'Executor', exact: true });
  if (executorId === 'local' && !(await executor.count())) return;
  await expect(executor).toHaveCount(1);
  await executor.selectOption(executorId);
  await expect(executor).toHaveValue(executorId);
}

export function projectPathField(field: Locator): Locator {
  return field.getByRole('textbox', { name: 'Project Path', exact: true });
}

export async function fillProjectPath(field: Locator, projectPath: string): Promise<Locator> {
  const path = projectPathField(field);
  await path.fill(projectPath);
  await expect(path).toHaveValue(projectPath);
  return path;
}

export interface LaunchTarget {
  projectPath: string;
  executorId?: string;
  agentId?: string;
  maxLaunches?: number;
  modelChoice?: WorkflowPickerChoice;
}

export async function configureLaunch(launch: Locator, target: LaunchTarget): Promise<Locator> {
  const defaults = await openLaunchDefaults(launch);
  const project = launch.locator('[data-workflow-launch-folder]');
  const start = launch.locator('[data-workflow-start]');
  const hasLaunchProject = (await project.count()) > 0;
  if (hasLaunchProject) {
    await selectLaunchExecutor(launch, target.executorId);
    await expect(project).toBeVisible();
    await project.clear();
    await expect(start).toBeDisabled();
  }
  if (target.modelChoice) {
    const field = launch.locator('[data-workflow-launch-model]');
    await chooseWorkflowModel(field, target.modelChoice, target.executorId);
    await expect(field.getByRole('button', { name: 'Clear', exact: true })).toBeVisible();
  }
  const agent = defaults.locator('[data-workflow-launch-agent]');
  if (target.agentId && (await agent.count()) > 0) {
    await agent.selectOption(target.agentId);
    await expect(agent).toHaveValue(target.agentId);
  }
  const budget = defaults.getByLabel('Launch budget', { exact: true });
  if (target.maxLaunches !== undefined) await budget.fill(String(target.maxLaunches));
  else await expect(budget).toHaveValue('');
  if (hasLaunchProject) {
    await project.fill(target.projectPath);
    await expect(project).toHaveValue(target.projectPath);
  }
  const summary = launch.locator('[data-workflow-preview-summary]');
  await expect(summary).toBeVisible({ timeout: 15_000 });
  return summary;
}

export async function refreshLaunchPreview(launch: Locator): Promise<{
  request: WorkflowPreviewRequest;
  preview: WorkflowPreviewResponse;
}> {
  await openLaunchDefaults(launch);
  const [reply] = await Promise.all([
    launch.page().waitForResponse(response => response.request().method() === 'POST'
      && new URL(response.url()).pathname === '/api/v1/workflows/preview'),
    launch.locator('[data-workflow-preview]').click(),
  ]);
  expect(reply.ok(), await reply.text()).toBe(true);
  await expect(launch.locator('[data-workflow-preview-summary]')).toBeVisible();
  return { request: reply.request().postDataJSON(), preview: await reply.json() };
}

export async function saveAndRun(draft: Locator, name: string): Promise<Locator> {
  const page = draft.page();
  await draft.getByRole('button', { name: 'Save and run', exact: true }).click();
  const save = page.getByRole('dialog', { name: 'Save workflow', exact: true });
  await save.getByLabel('Name', { exact: true }).fill(name);
  await save.locator('[data-workflow-save-submit]').click();
  const launch = page.getByRole('dialog', { name: `Run ${name}`, exact: true });
  await expect(launch.locator('[data-workflow-launch-context]')).toContainText('Revision 1');
  return launch;
}

export async function openNewWorkflow(page: Page): Promise<string> {
  const library = await openWorkflowLibrary(page);
  const before = new Set(await surfaceIds(page, '[data-workflow-editor-surface]', 'data-workflow-editor-surface'));
  await library.locator('[data-workflow-new]').click();
  let opened = '';
  await expect.poll(async () => {
    opened = (await surfaceIds(page, '[data-workflow-editor-surface]', 'data-workflow-editor-surface'))
      .find((id) => !before.has(id)) ?? '';
    return opened;
  }).not.toBe('');
  await expect(editorSurface(page, opened).locator('[data-workflow-editor-toolbar]')).toBeVisible();
  return opened;
}

export function editorSurface(page: Page, surfaceId: string): Locator {
  return page.locator(`[data-workflow-editor-surface="${surfaceId}"]`);
}

export function runSurface(page: Page, surfaceId: string): Locator {
  return page.locator(`[data-workflow-run-surface="${surfaceId}"]`);
}

export function liveActions(run: Locator, operationId: string): Locator {
  return run.locator(`[data-workflow-live-actions="${operationId}"]`);
}

export async function recordLiveDecision(actions: Locator, choice?: string): Promise<void> {
  const record = actions.getByRole('button', { name: 'Record decision', exact: true });
  if (choice) {
    await expect(actions.getByRole('radio', { checked: true })).toHaveCount(0);
    await expect(record).toBeDisabled();
    await actions.getByRole('radio', { name: choice, exact: true }).check();
  }
  await expect(record).toBeEnabled();
  await record.click();
}

export function tabFor(page: Page, surfaceId: string): Locator {
  return page.locator(`[role="tab"][id$="-tab-${surfaceId}"]`);
}

export async function selectTab(page: Page, surfaceId: string): Promise<void> {
  await tabFor(page, surfaceId).click();
  await expect(tabFor(page, surfaceId)).toHaveAttribute('aria-selected', 'true');
}

export async function showSimulationPane(surface: Locator): Promise<void> {
  const tabs = surface.getByRole('tablist', { name: 'Workflow authoring views' });
  await tabs.getByRole('tab', { name: 'Simulate', exact: true }).click();
  await expect(surface.locator('[data-workflow-simulation]')).toBeVisible();
}

export async function runSimulation(surface: Locator, preset = 'request-changes-twice'): Promise<void> {
  await showSimulationPane(surface);
  const presetSelect = surface.locator('[data-workflow-preset]');
  await presetSelect.selectOption(preset);
  await surface.locator('[data-workflow-simulate]').click();
  await expect(surface.locator('[data-workflow-graph] .svelte-flow')).toHaveCount(1);
}

export async function paintedGraph(
  page: Page,
  scope: Locator,
  expected: readonly string[],
  minimum = Math.min(3, expected.length),
): Promise<PaintedGraph> {
  let painted: PaintedGraph | null = null;
  await expect.poll(async () => {
    painted = await scope.evaluate((root, { ids, minimum }) => {
      const graphs = root.querySelectorAll('[data-workflow-graph] .svelte-flow');
      if (graphs.length !== 1) return null;
      const viewport = graphs[0]!.querySelector<HTMLElement>('.svelte-flow__viewport');
      const nodes: Record<string, { x: number; y: number }> = {};
      for (const id of ids) {
        const node = root.querySelector<HTMLElement>(`[data-workflow-node="${CSS.escape(id)}"]`);
        const rect = node?.getBoundingClientRect();
        if (!node || !rect || rect.width < 4 || rect.height < 4) return null;
        const x = rect.left + rect.width / 2;
        const y = rect.top + Math.min(rect.height / 2, 10);
        if (x < 0 || y < 0 || x > innerWidth || y > innerHeight) continue;
        const hit = document.elementFromPoint(x, y);
        if (hit?.closest('[data-workflow-node]') === node) nodes[id] = { x, y };
      }
      if (Object.keys(nodes).length < minimum) return null;
      return { nodes, transform: viewport?.style.transform ?? '' };
    }, { ids: expected as string[], minimum });
    return painted !== null;
  }, { message: `at least ${minimum} of ${expected.join(', ')} are painted and hit-testable` }).toBe(true);
  return painted!;
}

export async function expectGraphNotPainted(page: Page, previous: PaintedGraph, owner: Locator): Promise<void> {
  await expect.poll(() => page.evaluate(({ points }) => points.map(({ x, y }) => {
    const hit = document.elementFromPoint(x, y);
    return hit ? Boolean(hit.closest('[data-workflow-graph], .svelte-flow, [data-workflow-node]')) : false;
  }), { points: Object.values(previous.nodes) })).toEqual(Object.values(previous.nodes).map(() => false));
  await expect.poll(() => page.locator('[data-workflow-node]').evaluateAll((nodes) => nodes.filter((node) => {
    const rect = node.getBoundingClientRect();
    return rect.width > 0 && rect.height > 0 && node.checkVisibility({ visibilityProperty: true, opacityProperty: true });
  }).map((node) => node.getAttribute('data-workflow-node'))), { message: 'no workflow node is painted' }).toEqual([]);
  await expect(owner.locator('[data-workflow-graph]')).toHaveCount(0);
  await expect(owner.locator('[data-workflow-node]')).toHaveCount(0);
}

export async function selectedNode(scope: Locator): Promise<string | null> {
  return scope.locator('.workflow-trace-node-selected').getAttribute('data-workflow-node', { timeout: 2_000 }).catch(() => null);
}

export function chatComposer(page: Page): Locator {
  return page.locator('[data-composer] textarea').filter({ visible: true });
}

export async function panGraph(page: Page, scope: Locator, dx: number, dy: number): Promise<void> {
  const graph = scope.locator('[data-workflow-graph]');
  const start = await graph.locator('.svelte-flow__pane').evaluate((pane, { dx, dy }) => {
    const rect = pane.getBoundingClientRect();
    for (const horizontal of [0.15, 0.85, 0.5]) {
      for (const vertical of [0.3, 0.7, 0.5]) {
        const x = Math.round(rect.left + rect.width * horizontal);
        const y = Math.round(rect.top + rect.height * vertical);
        if (document.elementFromPoint(x, y) === pane && document.elementFromPoint(x + dx, y + dy) === pane) {
          return { x, y };
        }
      }
    }
    throw new Error('No exposed workflow canvas for the pan gesture');
  }, { dx, dy });
  const camera = () => graph.locator('.svelte-flow__viewport').evaluate(viewport => {
    const matrix = new DOMMatrixReadOnly(getComputedStyle(viewport).transform);
    return { x: matrix.e, y: matrix.f, zoom: matrix.a };
  });
  await page.mouse.move(start.x, start.y);
  const before = await camera();
  await page.mouse.down();
  await page.mouse.move(start.x + dx, start.y + dy, { steps: 8 });
  await page.mouse.up();
  await expect.poll(async () => {
    const after = await camera();
    return { dx: Math.round(after.x - before.x), dy: Math.round(after.y - before.y), zoom: after.zoom };
  }).toEqual({ dx, dy, zoom: before.zoom });
}

export async function hitsOutsideGraph(page: Page, points: { x: number; y: number }[], ownerSurfaceId: string): Promise<boolean> {
  return page.evaluate(({ points, owner }) => points.every(({ x, y }) => {
    const hit = document.elementFromPoint(x, y);
    if (!hit || hit.closest('[data-workflow-graph], [data-workflow-node]')) return false;
    return hit.closest('[data-workspace-surface-id]')?.getAttribute('data-workspace-surface-id') !== owner;
  }), { points, owner: ownerSurfaceId });
}

async function openReplacementChat(page: Page, integration: IntegrationFixture, width: number): Promise<void> {
  const chatId = integration.newChatId();
  const turn = await integration.client.startDirectChat({
    chatId, content: 'Synthetic replacement chat', projectPath: integration.dirs.project,
    agent: integration.directAgents.anthropic,
  });
  await integration.client.waitForTurnTerminal(chatId, turn.turnId);
  await page.setViewportSize({ width, height: 900 });
  await page.goto(`${integration.garcon.baseUrl}/chat/${encodeURIComponent(chatId)}`);
}

export async function openWorkspaceWithFilesWindow(page: Page, integration: IntegrationFixture, width = 1400): Promise<void> {
  await openReplacementChat(page, integration, width);
  await expect(chatComposer(page)).toBeVisible();
  await expect(page.locator('[data-file-tree-breadcrumbs]:visible')).toHaveCount(1);
}

export async function openWorkspace(page: Page, integration: IntegrationFixture, width = 1400): Promise<string> {
  await openReplacementChat(page, integration, width);
  await collapseCanonicalFilesWindow(page);
  await expect(chatComposer(page)).toBeVisible();
  const chatSurface = await page.locator('[data-workspace-window-current="true"]').getAttribute('data-workspace-window-active-surface');
  if (!chatSurface) throw new Error('The replacement chat has no workspace surface.');
  return chatSurface;
}

export async function dismissWorkflowSetup(page: Page): Promise<void> {
  const setup = page.getByRole('dialog', { name: 'Setup' });
  if (await setup.isVisible()) await setup.getByRole('button', { name: 'Close', exact: true }).last().click();
}

export function sourceContent(surface: Locator): Locator {
  return surface.locator('[data-workflow-source-editor] .cm-content');
}

export async function typeIntoSource(page: Page, surface: Locator, text: string): Promise<void> {
  const content = sourceContent(surface);
  await content.click();
  await page.keyboard.press('ControlOrMeta+End');
  await page.keyboard.type(text);
  await expect(content).toContainText(text.trim());
}

export async function openLiveRunById(page: Page, runId: string): Promise<string> {
  const row = page.locator(`[data-sidebar-workflow-run="${runId}"]`);
  await expect(row).toBeVisible();
  await row.click();
  const surfaceId = `workflow-run:${runId}`;
  await expect(page.locator(`[data-workflow-run-surface="${surfaceId}"]`)).toBeVisible();
  return surfaceId;
}

export async function expectServedWebBuild(baseUrl: string): Promise<string[]> {
  const buildDir = new URL('../../web/build/', import.meta.url);
  const scriptPaths = (html: string) => [...new Set(
    [...html.matchAll(/\/(_app\/immutable\/[^"'?#\s]+\.js)/g)].map((match) => match[1]!),
  )].sort();
  const shell = await fetch(`${baseUrl}/`);
  expect(shell.ok).toBe(true);
  const assets = scriptPaths(await shell.text());
  expect(assets.length).toBeGreaterThan(0);
  expect(assets).toEqual(scriptPaths(await Bun.file(new URL('index.html', buildDir)).text()));
  for (const asset of assets) {
    const served = Buffer.from(await (await fetch(`${baseUrl}/${asset}`)).arrayBuffer());
    const local = Buffer.from(await Bun.file(new URL(asset, buildDir)).arrayBuffer());
    expect({ asset, same: served.equals(local) }).toEqual({ asset, same: true });
  }
  return assets;
}
