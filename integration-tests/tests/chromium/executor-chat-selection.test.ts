import { expect, test } from 'bun:test';
import { expect as browserExpect } from 'playwright/test';
import type { Locator, Page, Request } from 'playwright';
import { mkdir } from 'node:fs/promises';
import { join } from 'node:path';
import { effectiveExecutorId } from '../../../contract/executors.js';
import { withChromiumFixture } from '../../support/chromium-fixture.js';
import { collapseCanonicalFilesWindow } from '../../support/chromium-workspace.js';
import { Deferred } from '../../support/deferred.js';
import { dismissNewChatLanding } from '../../support/new-chat-project.js';

async function checkStandaloneModelFit(page: Page, trigger: Locator, align: 'start' | 'end'): Promise<void> {
  await browserExpect(trigger).toBeEnabled();
  const combined = await trigger.innerText();
  const combinedWidth = (await trigger.boundingBox())!.width;
  const constrain = (width: number | null) => trigger.evaluate((node, max) => {
    node.parentElement!.style.maxWidth = max === null ? '' : `${max}px`;
  }, width);
  await constrain(36);
  const more = page.getByRole('dialog').getByRole('button', { name: 'More model settings', exact: true });
  await browserExpect(trigger).toBeHidden();
  await more.click();
  const rows = page.getByRole('menu').getByRole('menuitem');
  await browserExpect(rows).toHaveCount(1);
  const [agent, model] = (await rows.locator('[data-menu-description]').innerText()).split(' / ');
  expect(combined).toBe(`${agent} ${model}`);
  const desktop = page.viewportSize()!;
  await rows.focus();
  await page.setViewportSize({ width: 600, height: desktop.height });
  await browserExpect(rows).toBeFocused();
  await page.setViewportSize(desktop);
  await browserExpect(rows).toBeFocused();
  await rows.click();
  const picker = page.locator('[data-slot="model-selector-columns"]');
  await browserExpect(picker).toBeVisible();
  await page.keyboard.press('Escape');
  await browserExpect(picker).toHaveCount(0);
  await browserExpect(more).toBeFocused();
  await constrain(combinedWidth - 1);
  await browserExpect(trigger).toHaveText(model!);
  await browserExpect(trigger).toBeFocused();
  expect(await trigger.evaluate(node => node.scrollWidth <= node.clientWidth)).toBe(true);
  expect(await trigger.evaluate((node, side) => {
    const button = node.getBoundingClientRect();
    const field = node.parentElement!.getBoundingClientRect();
    return Math.abs(side === 'start' ? button.left - field.left : button.right - field.right);
  }, align)).toBeLessThan(1);
  await constrain(null);
  await browserExpect(trigger).toHaveText(combined);
}

test('chat host selectors fit narrow containers and commit cancellable handoffs without sending', async () => {
  const failedResponses: Promise<{ url: string; status: number; body: string; beforeHandoff: boolean }>[] = [];
  await withChromiumFixture('chat-host-selection', async ({ page, integration, browserErrors }, phase) => {
    const requestsBeforeHandoff = new WeakSet<Request>();
    const consoleErrorUrls: string[] = [];
    let handoffSubmitted = false;
    let runRequests = 0;
    page.on('request', request => {
      const { pathname } = new URL(request.url());
      if (pathname === '/api/v1/chats/agent-handoff') handoffSubmitted = true;
      if (pathname === '/api/v1/chats/run') runRequests += 1;
      if (!handoffSubmitted) requestsBeforeHandoff.add(request);
    });
    page.on('console', message => {
      if (message.type() === 'error') consoleErrorUrls.push(message.location().url);
    });
    page.on('response', response => {
      if (response.status() >= 400) failedResponses.push(response.text().then(body => ({
        url: response.url(), status: response.status(), body,
        beforeHandoff: requestsBeforeHandoff.has(response.request()),
      })).catch(() => ({ url: response.url(), status: response.status(), body: 'unavailable', beforeHandoff: false })));
    });
    const { client, executionDirs, directAgents } = integration;
    await client.put(`/api/v1/api-provider-assignments?executorId=local&apiProviderId=${directAgents.openAi.provider.providerId}`, {});
    const label = 'Production build and review execution host';
    await client.patch(`/api/v1/executors/${client.executorId}`, { label });
    await mkdir(join(executionDirs.project, 'destination'));
    const chatId = integration.newChatId();
    const accepted = await client.startDirectChat({ chatId, projectPath: executionDirs.project,
      content: 'Synthetic host selection', agent: directAgents.openAi });
    await client.waitForTurnTerminal(chatId, accepted.turnId);
    await page.goto(`${integration.garcon.baseUrl}/chat/${chatId}`);
    await collapseCanonicalFilesWindow(page);
    const controls = () => page.locator('[data-slot="composer-bottom-bar"]:visible');
    const host = () => controls().getByRole('button', { name: `Executor: ${label}`, exact: true });
    await browserExpect(host()).toBeVisible();
    const artifacts = join(import.meta.dirname, '../../artifacts/chromium');
    await mkdir(artifacts, { recursive: true });
    for (const width of [1440, 850, 390]) {
      phase(`composer controls at ${width}px`);
      await page.setViewportSize({ width, height: 900 });
      await browserExpect(host()).toBeVisible();
      await browserExpect.poll(() => controls().evaluate(element => {
        const outer = element.getBoundingClientRect();
        const buttons = [...element.querySelectorAll<HTMLButtonElement>('button')]
          .filter(button => button.checkVisibility({ checkVisibilityCSS: true })
            && !button.closest('[aria-hidden="true"]'));
        const rectangles = buttons.map(button => button.getBoundingClientRect());
        return rectangles.every((rect, index) => rect.left >= outer.left && rect.right <= outer.right
          && rectangles.slice(index + 1).every(other => rect.right <= other.left || rect.left >= other.right
            || rect.bottom <= other.top || rect.top >= other.bottom));
      })).toBe(true);
      if (width < 900) {
        await browserExpect.poll(() => host().evaluate(element => element.getBoundingClientRect().width)).toBe(36);
      }
      await host().click();
      await browserExpect(page.getByRole('menuitemradio', { name: label, exact: true })).toBeVisible();
      await page.keyboard.press('Escape');
      await page.screenshot({ path: join(artifacts, `chat-host-${width}.png`) });
    }
    await page.setViewportSize({ width: 1440, height: 900 });
    phase('cancelled handoff');
    const composer = page.locator('[data-composer] textarea:visible');
    await composer.fill('Synthetic retained handoff input');
    await host().click();
    await page.getByRole('menuitemradio', { name: 'Local', exact: true }).click();
    await browserExpect(page.getByRole('heading', { name: 'Move to Local' })).toBeVisible();
    await checkStandaloneModelFit(page, page.getByRole('dialog').locator('[data-slot="model-selector-trigger"]'), 'start');
    await page.getByRole('button', { name: 'Cancel', exact: true }).click();
    await browserExpect(composer).toHaveValue('Synthetic retained handoff input');
    await browserExpect(host()).toBeVisible();
    expect((await client.getChatSnapshot(chatId)).chat.executorId).toBe(client.executorId);
    phase('destination confirmation');
    const handoffCommitted = page.waitForResponse(response =>
      new URL(response.url()).pathname === '/api/v1/chats/agent-handoff');
    const destinationResolution = page.waitForResponse(response => {
      const url = new URL(response.url());
      return url.pathname === '/api/v1/projects/resolve' && url.searchParams.get('chatId') === chatId
        && url.searchParams.get('executorId') === 'local' && response.status() === 200;
    });
    await host().click();
    await page.getByRole('menuitemradio', { name: 'Local', exact: true }).click();
    await page.getByLabel('Destination project folder').fill(integration.dirs.project);
    await page.getByRole('button', { name: 'Use This Executor', exact: true }).click();
    expect((await handoffCommitted).status()).toBe(200);
    await browserExpect(controls().getByRole('button', { name: 'Executor: Local', exact: true })).toBeVisible();
    expect(effectiveExecutorId((await client.getChatSnapshot(chatId)).chat.executorId)).toBe('local');
    expect(await (await destinationResolution).json()).toMatchObject({
      target: { kind: 'chat', chatId, executorId: 'local', projectPath: integration.dirs.project },
      resolution: { kind: 'available' },
    });
    await browserExpect(composer).toHaveValue('Synthetic retained handoff input');
    expect(runRequests).toBe(0);
    await page.getByRole('button', { name: 'Send message', exact: true }).click();
    await browserExpect(composer).toHaveValue('');
    expect(effectiveExecutorId((await client.getChatSnapshot(chatId)).chat.executorId)).toBe('local');
    await browserExpect(controls().getByRole('button', { name: 'Executor: Local', exact: true })).toBeVisible();
    await browserExpect(page.getByText('The chat project changed', { exact: true })).toHaveCount(0);

    phase('new-chat project target');
    await integration.client.put('/api/v1/app/settings', { paths: { byExecutor: { [integration.client.executorId]: { pinnedPaths: [integration.executionDirs.project] } } } });
    await page.getByRole('button', { name: 'New Chat', exact: true }).click();
    const dialog = page.getByRole('dialog');
    await dialog.locator('[data-executor-picker]').click();
    await page.getByRole('menuitemradio', { name: label, exact: true }).click();
    const projectCard = dialog.getByRole('region', { name: 'Saved and recent projects', exact: true })
      .getByRole('button', { name: `${label}: ${executionDirs.project}`, exact: true });
    await projectCard.click();
    await browserExpect(projectCard).toHaveAttribute('aria-pressed', 'true');
    await browserExpect(dialog.getByRole('region', { name: 'Worktrees', exact: true })
      .getByText(executionDirs.project, { exact: true })).toBeVisible();
    for (const width of [1440, 390]) {
      await page.setViewportSize({ width, height: 900 });
      const picker = dialog.locator('[data-executor-picker]');
      const project = dialog.getByRole('button', { name: 'Choose folder', exact: true });
      const pickerRect = (await picker.boundingBox())!;
      const projectRect = (await project.boundingBox())!;
      expect(pickerRect.height).toBe(projectRect.height);
      expect(pickerRect.x + pickerRect.width <= projectRect.x || projectRect.x + projectRect.width <= pickerRect.x
        || pickerRect.y + pickerRect.height <= projectRect.y || projectRect.y + projectRect.height <= pickerRect.y).toBe(true);
      expect(await picker.locator('.executor-label').evaluate(element => getComputedStyle(element).display)).not.toBe('none');
      await page.screenshot({ path: join(artifacts, `new-chat-host-${width}.png`) });
    }
    await page.setViewportSize({ width: 1440, height: 900 });
    const modelTrigger = dialog.locator('[data-slot="model-selector-trigger"]');
    await modelTrigger.click();
    expect(await page.locator('[data-slot="model-selector-executors"]').count()).toBe(0);
    await page.keyboard.press('Escape');
    await page.keyboard.press('Escape');
    phase('one-shot host column');
    await page.getByRole('button', { name: 'More actions', exact: true }).click();
    await page.getByRole('menuitem', { name: 'Settings', exact: true }).click();
    await page.getByRole('tab', { name: 'Automation', exact: true }).click();
    const generation = page.getByRole('dialog').locator('[data-slot="model-selector-trigger"]').first();
    await checkStandaloneModelFit(page, generation, 'end');
    await generation.click();
    const columns = page.locator('[data-slot="model-selector-columns"]');
    await browserExpect(columns.locator('[data-slot="model-selector-executors"]')).toBeVisible();
    expect(await columns.evaluate(element => Boolean(element.firstElementChild?.querySelector('[data-slot="model-selector-executors"]')))).toBe(true);
    await page.screenshot({ path: join(artifacts, 'generation-host-columns.png') });
    await page.keyboard.press('Escape');
    await page.setViewportSize({ width: 390, height: 900 });
    await generation.click();
    const compact = page.locator('[data-slot="model-selector-compact"]');
    await browserExpect(compact).toBeVisible();
    await page.screenshot({ path: join(artifacts, 'generation-host-compact.png') });
    const failures = await Promise.all(failedResponses);
    for (const failure of failures) {
      const url = new URL(failure.url);
      expect(failure.beforeHandoff).toBe(true);
      expect(url.pathname).toBe('/api/v1/projects/resolve');
      expect(Object.fromEntries(url.searchParams)).toEqual({
        chatId, expectedProjectPath: executionDirs.project, executorId: client.executorId,
      });
      expect(failure.status).toBe(409);
      expect(JSON.parse(failure.body)).toMatchObject({ success: false, errorCode: 'PROJECT_PATH_CHANGED' });
    }
    expect(consoleErrorUrls.sort()).toEqual(failures.map(failure => failure.url).sort());
    expect(browserErrors.splice(0)).toEqual(failures.map(() =>
      'console.error: Failed to load resource: the server responded with a status of 409 (Conflict)',
    ));
  }, async () => ({ failedResponses: await Promise.all(failedResponses) }),
  { executionBackend: 'remote-controller-dials', projectRoots: 'separate' });
}, 180_000);

test('a long generation executor name leaves room for every model field control', async () => {
  await withChromiumFixture('generation-executor-field', async ({ page, integration }) => {
    const { client, directAgents } = integration;
    const { agentId, provider } = directAgents.openAi;
    const label = 'Generation-'.padEnd(100, 'W');
    await client.patch(`/api/v1/executors/${client.executorId}`, { label });
    await client.updateSettings({ ui: { commitMessage: {
      executorId: client.executorId, agentId, model: provider.model,
      apiProviderId: provider.providerId, modelEndpointId: provider.endpointId, modelProtocol: provider.protocol,
    } } });
    const card = page.getByRole('group', { name: 'Commit message model', exact: true });
    const selector = card.locator('[data-slot="model-selector-trigger"]');
    const discovery = new Deferred<void>();
    await page.route('**/api/v1/executors', async route => {
      await discovery.promise;
      await route.continue();
    });
    try {
      await page.goto(integration.garcon.baseUrl, { waitUntil: 'domcontentloaded' });
      await dismissNewChatLanding(page);
      await page.getByRole('button', { name: 'More actions', exact: true }).click();
      await page.getByRole('menuitem', { name: 'Settings', exact: true }).click();
      await page.getByRole('tab', { name: 'Automation', exact: true }).click();
      await browserExpect(card.getByText('Remote executor', { exact: true })).toBeVisible();
      await browserExpect(selector).toBeVisible();
      await browserExpect(selector).not.toHaveAccessibleDescription(new RegExp(client.executorId));
    } finally {
      discovery.resolve();
    }
    const host = card.getByText(label, { exact: true });
    await browserExpect(host).toBeVisible();
    await browserExpect(selector).toHaveAccessibleDescription(new RegExp(label));
    for (const width of [640, 680, 390, 1440]) {
      await page.setViewportSize({ width, height: 900 });
      await browserExpect.poll(() => host.evaluate(node => {
        const card = node.closest('[role="group"]')!;
        const field = card.getBoundingClientRect();
        const name = node.getBoundingClientRect();
        return [...card.querySelectorAll('button')].filter(button => {
          const rect = button.getBoundingClientRect();
          const overlapsName = rect.left < name.right && rect.right > name.left
            && rect.top < name.bottom && rect.bottom > name.top;
          return rect.width > 0 && (overlapsName || rect.left < field.left || rect.right > field.right);
        }).map(button => button.getAttribute('aria-label') ?? button.textContent?.trim());
      }), { message: `Overlapping or out-of-bounds field controls at ${width}px` }).toEqual([]);
    }
  }, undefined, { executionBackend: 'remote-controller-dials' });
}, 60_000);

test('accepted executor handoffs update the Files target before background chat refresh', async () => {
  await withChromiumFixture('chat-host-handoff-project', async ({ page, integration, assertNoBrowserErrors }) => {
    const { client, executionDirs, directAgents } = integration;
    await client.put(`/api/v1/api-provider-assignments?executorId=local&apiProviderId=${directAgents.openAi.provider.providerId}`, {});
    const chatId = integration.newChatId();
    const accepted = await client.startDirectChat({ chatId, projectPath: executionDirs.project,
      content: 'Synthetic handoff binding', agent: directAgents.openAi });
    await client.waitForTurnTerminal(chatId, accepted.turnId);
    await page.goto(`${integration.garcon.baseUrl}/chat/${chatId}`);
    const project = page.locator('[data-file-tree-breadcrumbs]:visible [aria-current="location"]');
    await browserExpect(project).toHaveAttribute('title', executionDirs.project);
    const controls = page.locator('[data-slot="composer-bottom-bar"]:visible');
    await controls.getByRole('button', { name: 'Executor: Integration worker', exact: true }).click();
    await page.getByRole('menuitemradio', { name: 'Local', exact: true }).click();
    await page.getByLabel('Destination project folder').fill(integration.dirs.project);
    await page.getByRole('button', { name: 'Use This Executor', exact: true }).click();
    await browserExpect(controls.getByRole('button', { name: 'Executor: Local', exact: true })).toBeVisible();
    const refreshGate = new Deferred<void>();
    await page.route('**/api/v1/chats', async route => {
      await refreshGate.promise;
      await route.continue();
    });
    try {
      await page.locator('[data-composer] textarea:visible').fill('Synthetic handoff destination');
      await page.getByRole('button', { name: 'Send message', exact: true }).click();
      await browserExpect(project).toHaveAttribute('title', integration.dirs.project);
      assertNoBrowserErrors();
    } finally {
      refreshGate.resolve();
      await page.unrouteAll({ behavior: 'wait' });
    }
  }, undefined, { executionBackend: 'remote-controller-dials', projectRoots: 'separate' });
}, 180_000);
