import { WORKFLOW_SEMANTICS } from '../../contract/workflow-types.js';
import type { Locator, Page, Route } from 'playwright';
import { expect } from 'playwright/test';
import { collapseCanonicalFilesWindow } from './chromium-workspace.js';
import type { IntegrationFixture } from './integration-fixture.js';
import type {
  WorkflowBundle,
  WorkflowCause,
  WorkflowRun,
  WorkflowRunDetail,
  WorkflowSimulateRequest,
  WorkflowSimulateResponse,
  WorkflowTraceOperation,
  WorkflowValidateRequest,
  WorkflowValidateResponse,
} from '../../contract/workflow-types.js';

export const LIVE_RUN_ID = 'run-synthetic-review';
export const REVIEW_LOOP_NODES = ['op-write', 'op-review-1', 'op-fix-1', 'op-review-2', 'op-fix-2', 'op-review-3'];
const SYNTHETIC_DIGEST = `sha256:${'1'.repeat(64)}`;
const SYNTHETIC_SOURCE = 'async def run(wf, inputs):\n    return "synthetic"\nworkflow(name="Synthetic review", run=run)\n';

export interface Point { x: number; y: number }
export interface PaintedGraph { nodes: Record<string, Point>; transform: string }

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

function reviewLoopTrace(live: boolean): WorkflowTraceOperation[] {
  const attempt = (chatId: string) => live ? { attempts: [{ number: 1, status: 'completed' as const, chatId }] } : {};
  return [
    operation('op-write', 'agent', 'write', 1, [{ kind: 'entry' }], {
      data: { topic: 'Synthetic topic' }, result: { text: 'Synthetic draft A' }, ...attempt('1000000000000101'),
    }),
    operation('op-review-1', 'user_decision', 'review', 1, [{ kind: 'completion', operationId: 'op-write' }]),
    operation('op-fix-1', 'fork', 'fix', 1, [{ kind: 'choice', operationId: 'op-review-1', choiceId: 'changes_requested' }], {
      forkFrom: 'op-write', result: { text: 'Synthetic draft B' }, ...attempt('1000000000000102'),
    }),
    operation('op-review-2', 'user_decision', 'review', 2, [{ kind: 'completion', operationId: 'op-fix-1' }]),
    operation('op-fix-2', 'fork', 'fix', 2, [{ kind: 'choice', operationId: 'op-review-2', choiceId: 'changes_requested' }], {
      forkFrom: 'op-fix-1', result: { text: 'Synthetic draft C' }, ...attempt('1000000000000103'),
    }),
    operation('op-review-3', 'user_decision', 'review', 3, [{ kind: 'completion', operationId: 'op-fix-2' }], {
      status: live ? 'running' : 'completed',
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
      scenarioDigest: `sha256:${'2'.repeat(64)}`, status: 'completed', pending: [], trace: reviewLoopTrace(false),
      diagnostics: [], unusedFixtures: [], truncated: false, result: { text: 'Synthetic draft C' },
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

export async function mockWorkflowRun(page: Page): Promise<void> {
  const run: WorkflowRun = {
    runId: LIVE_RUN_ID, name: 'Synthetic review', status: 'awaiting-decision', archived: false,
    bundleDigest: SYNTHETIC_DIGEST, journalVersion: 7, isDraftTest: false,
    origin: { kind: 'manual' },
    createdAt: '2026-01-01T00:00:00.000Z', updatedAt: '2026-01-01T00:05:00.000Z',
  };
  const detail: WorkflowRunDetail = {
    run, inputs: { topic: 'Synthetic topic' }, budget: { launchesUsed: 3, maxLaunches: 10 },
    outstanding: { claimedAttempts: 0, unknownAttempts: 0, canArchive: false, canAbandon: false },
    trace: reviewLoopTrace(true), pending: [],
  };
  const bundle: WorkflowBundle = { entry: 'main.py', semanticsVersion: WORKFLOW_SEMANTICS, files: { 'main.py': SYNTHETIC_SOURCE } };

  await page.route('**/api/v1/workflows/runs?*', (route) => fulfillJson(route, { runs: [run] }));
  await page.route('**/api/v1/workflows/runs', (route) => route.request().method() === 'GET'
    ? fulfillJson(route, { runs: [run] }) : route.fallback());
  await page.route('**/api/v1/workflows/runs/detail?*', (route) => fulfillJson(route, detail));
  await page.route('**/api/v1/workflows/bundles?*', (route) => fulfillJson(route, { bundleDigest: SYNTHETIC_DIGEST, bundle }));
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

export function tabFor(page: Page, surfaceId: string): Locator {
  return page.locator(`[role="tab"][id$="-tab-${surfaceId}"]`);
}

export async function windowIdOf(page: Page, surfaceId: string): Promise<string> {
  const id = await tabFor(page, surfaceId).evaluate((tab) =>
    tab.closest('[data-workspace-window-tabs]')?.getAttribute('data-workspace-window-tabs') ?? '');
  if (!id) throw new Error(`Surface ${surfaceId} has no workspace window tab.`);
  return id;
}

export async function selectTab(page: Page, surfaceId: string): Promise<void> {
  await tabFor(page, surfaceId).click();
  await expect(tabFor(page, surfaceId)).toHaveAttribute('aria-selected', 'true');
}

export async function showSimulationPane(surface: Locator): Promise<void> {
  const panes = surface.getByRole('tablist', { name: 'Workflow views' });
  if (await panes.isVisible()) await panes.getByRole('tab', { name: 'Simulation', exact: true }).click();
  await expect(surface.locator('[data-workflow-simulation]')).toBeVisible();
}

export async function runSimulation(surface: Locator, preset = 'request-changes-twice'): Promise<void> {
  await showSimulationPane(surface);
  const presetSelect = surface.locator('[data-workflow-preset]');
  if (await presetSelect.count()) await presetSelect.selectOption(preset);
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

export async function expectTabStopsOutside(page: Page, ownerSelector: string, start: Locator, presses = 12): Promise<void> {
  await start.focus();
  for (let index = 0; index < presses; index += 1) {
    await page.keyboard.press('Tab');
    expect(await page.evaluate((selector) => Boolean(document.activeElement?.closest(selector)), ownerSelector)).toBe(false);
  }
}

export async function selectedNode(scope: Locator): Promise<string | null> {
  return scope.locator('.workflow-trace-node-selected').getAttribute('data-workflow-node', { timeout: 2_000 }).catch(() => null);
}

export async function contentShot(page: Page, windowId: string): Promise<Buffer> {
  await page.mouse.move(0, 0);
  await page.evaluate(() => (document.activeElement as HTMLElement | null)?.blur());
  const content = page.locator(`[data-workspace-window-id="${windowId}"] [data-workspace-window-content]`);
  let previous = await content.screenshot({ animations: 'disabled', caret: 'hide' });
  for (let attempt = 0; attempt < 10; attempt += 1) {
    await page.waitForTimeout(200);
    const current = await content.screenshot({ animations: 'disabled', caret: 'hide' });
    if (current.equals(previous)) return current;
    previous = current;
  }
  throw new Error(`Window ${windowId} content did not settle for a stable screenshot.`);
}

export function chatTab(page: Page, windowId: string): Locator {
  return page.locator(`[data-workspace-window-tabs="${windowId}"]`).getByRole('tab', { name: 'Chat', exact: true });
}

export function chatComposer(page: Page): Locator {
  return page.locator('[data-composer] textarea').filter({ visible: true });
}

export interface Region { x: number; y: number; width: number; height: number }

export async function regionWithin(page: Page, element: Locator, windowId: string): Promise<Region> {
  const box = (await element.boundingBox())!;
  const content = (await page.locator(`[data-workspace-window-id="${windowId}"] [data-workspace-window-content]`).boundingBox())!;
  return { x: box.x - content.x, y: box.y - content.y, width: box.width, height: box.height };
}

export async function pixelDifference(page: Page, first: Buffer, second: Buffer, region?: Region): Promise<number> {
  return page.evaluate(async ({ a, b, region }) => {
    const load = async (data: string) => {
      const image = new Image();
      image.src = `data:image/png;base64,${data}`;
      await image.decode();
      return image;
    };
    const [left, right] = await Promise.all([load(a), load(b)]);
    if (left.width !== right.width || left.height !== right.height) return -1;
    const { width, height } = left;
    const pixels = (image: HTMLImageElement) => {
      const canvas = document.createElement('canvas');
      canvas.width = width;
      canvas.height = height;
      const context = canvas.getContext('2d')!;
      context.drawImage(image, 0, 0);
      return context.getImageData(0, 0, width, height).data;
    };
    const one = pixels(left);
    const two = pixels(right);
    const area = region ?? { x: 0, y: 0, width, height };
    let count = 0;
    for (let y = Math.max(0, Math.floor(area.y)); y < Math.min(height, Math.ceil(area.y + area.height)); y += 1) {
      for (let x = Math.max(0, Math.floor(area.x)); x < Math.min(width, Math.ceil(area.x + area.width)); x += 1) {
        const index = (y * width + x) * 4;
        if ([0, 1, 2].some((channel) => Math.abs(one[index + channel]! - two[index + channel]!) > 8)) count += 1;
      }
    }
    return count;
  }, { a: first.toString('base64'), b: second.toString('base64'), region });
}

export async function panGraph(page: Page, scope: Locator, dx: number, dy: number): Promise<void> {
  const box = (await scope.locator('[data-workflow-graph] .svelte-flow__pane').boundingBox())!;
  const start = { x: box.x + 12, y: box.y + box.height - 12 };
  await page.mouse.move(start.x, start.y);
  await page.mouse.down();
  await page.mouse.move(start.x + dx, start.y + dy, { steps: 8 });
  await page.mouse.up();
}

export async function hitsOutsideGraph(page: Page, points: { x: number; y: number }[], ownerSurfaceId: string): Promise<boolean> {
  return page.evaluate(({ points, owner }) => points.every(({ x, y }) => {
    const hit = document.elementFromPoint(x, y);
    if (!hit || hit.closest('[data-workflow-graph], [data-workflow-node]')) return false;
    return hit.closest('[data-workspace-surface-id]')?.getAttribute('data-workspace-surface-id') !== owner;
  }), { points, owner: ownerSurfaceId });
}

export async function closeDraft(page: Page, surfaceId: string): Promise<void> {
  const tab = tabFor(page, surfaceId);
  await tab.hover();
  await tab.locator(`[data-workspace-window-tab-close="${surfaceId}"]`).click();
  const discard = page.getByRole('button', { name: 'Discard draft', exact: true });
  await discard.click({ timeout: 2_000 }).catch(() => undefined);
  await expect(tab).toHaveCount(0);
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

export const LIVE_RUN_SOURCE_MARKER = 'Synthetic review';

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

export async function expectSourceNotPainted(page: Page, surfaceId: string, point: Point): Promise<void> {
  const owner = `[data-workflow-editor-surface="${surfaceId}"], [data-workflow-run-surface="${surfaceId}"]`;
  await expect.poll(() => page.evaluate(({ x, y, owner }) =>
    Boolean(document.elementFromPoint(x, y)?.closest('.cm-editor')?.closest(owner)), { ...point, owner })).toBe(false);
  await expect.poll(() => page.locator(`:is(${owner}) .cm-editor`).evaluateAll((editors) => editors.filter((editor) => {
    const rect = editor.getBoundingClientRect();
    return rect.width > 0 && rect.height > 0 && editor.checkVisibility({ visibilityProperty: true, opacityProperty: true });
  }).length)).toBe(0);
}

export async function sourcePoint(surface: Locator): Promise<Point> {
  const box = (await sourceContent(surface).boundingBox())!;
  return { x: box.x + Math.min(40, box.width / 2), y: box.y + 8 };
}

export async function openLiveRun(page: Page): Promise<string> {
  return openLiveRunById(page, LIVE_RUN_ID);
}

export async function openLiveRunById(page: Page, runId: string): Promise<string> {
  const library = await openWorkflowLibrary(page);
  const row = library.locator(`[data-workflow-library-run="${runId}"]`);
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
