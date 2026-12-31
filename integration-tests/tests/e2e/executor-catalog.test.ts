import { pasteEditorText } from '../../support/lightpanda-preambles.js';
import { clickOnNextFrame } from '../../support/lightpanda-action.js';
import { expect, test } from 'bun:test';
import { mkdir } from 'node:fs/promises';
import { join } from 'node:path';
import { openModelSelector, selectExecutor, selectModelOption } from '../../support/executor-ui.js';
import { withE2eFixture } from '../../support/e2e-fixture.js';
import { initializeFixtureRepository } from '../../support/git-fixture.js';
import { SpaDriver } from '../../support/spa-driver.js';
import { startScriptedClaudeTestEnvironment } from '../../support/scripted-claude.js';
import { claudeText } from '../../support/fake-claude-model.js';
import { liveClaudeStartRequest } from '../../support/live-claude.js';

function installRemoteCatalogGate({ executorId, holdInitially }: { executorId: string; holdInitially: boolean }) {
  const originalFetch = globalThis.fetch.bind(globalThis);
  let phase = 1;
  let release = () => {};
  const hold = () => new Promise<void>((resolve) => { release = resolve; });
  let catalogGate = holdInitially ? hold() : null;
  let attempts = 0;
  let aborts = 0;
  document.addEventListener('hold-remote-catalog', () => { phase += 1; catalogGate = hold(); });
  document.addEventListener('release-remote-catalog', () => release());
  const gatedFetch = async (input: RequestInfo | URL, init?: RequestInit) => {
    const url = new URL(input instanceof Request ? input.url : String(input), location.href);
    if (url.pathname === '/api/v1/models' && url.searchParams.get('executorId') === executorId && catalogGate) {
      attempts += 1;
      document.documentElement.dataset.remoteCatalogPhase = String(phase);
      document.documentElement.dataset.remoteCatalogAttempts = String(attempts);
      document.documentElement.dataset.remoteCatalogPending = 'true';
      const signal = input instanceof Request ? input.signal : init?.signal;
      signal?.addEventListener('abort', () => {
        aborts += 1;
        document.documentElement.dataset.remoteCatalogAborts = String(aborts);
      }, { once: true });
      await catalogGate;
    }
    return originalFetch(input, init);
  };
  Object.defineProperty(globalThis, 'fetch', { configurable: true, writable: true, value: gatedFetch });
}

test('cold remote chats load their catalog before submission and refresh it after executor replacement', async () => {
  await withE2eFixture('executor-cold-catalog', async (fixture) => {
    const { client, directAgents, dirs, fakeProviders } = fixture.integration;
    const chatId = fixture.integration.newChatId();
    const started = await client.startChat({
      ...client.directStartRequest({ chatId, content: 'Synthetic saved remote turn', projectPath: dirs.project, agent: directAgents.openAi }),
      thinkingMode: 'high',
    });
    await client.waitForTurnTerminal(chatId, started.turnId);
    await fixture.page.evaluateOnNewDocument(installRemoteCatalogGate, { executorId: client.executorId, holdInitially: true });
    const app = new SpaDriver(fixture.page, fixture.integration);
    await app.openChat(chatId);
    await fixture.waitForSpaWebSocket();
    for (const phase of [1, 2]) {
      if (phase === 2) {
        await fixture.page.evaluate(() => document.dispatchEvent(new Event('hold-remote-catalog')));
        await fixture.integration.crashAndRestartExecutorWorker();
      }
      await fixture.page.waitForFunction((expected) => document.documentElement.dataset.remoteCatalogPhase === String(expected), { timeout: 20_000 }, phase);
      if (phase === 1) {
        await openModelSelector(fixture.page, '[data-composer]');
        await fixture.page.waitForFunction(() => {
          const picker = document.querySelector('[data-popover-content], [data-dialog-content]');
          return [...(picker?.querySelectorAll('[role="status"]') ?? [])]
            .some((element) => element.textContent?.trim() === 'Loading models...');
        });
        expect(await fixture.page.evaluate(() => document.documentElement.dataset.remoteCatalogAttempts)).toBe('1');
        expect(await fixture.page.evaluate(() => document.documentElement.dataset.remoteCatalogAborts ?? '0')).toBe('0');
        const pickerText = await fixture.page.$eval('[data-popover-content], [data-dialog-content]', (element) => element.textContent ?? '');
        expect(pickerText).toContain('Loading models...');
        expect(pickerText).not.toContain('No models available');
        await fixture.page.keyboard.press('Escape');
      }
      const prompt = `Synthetic catalog-gated turn ${phase}`;
      await app.fill('[data-composer] textarea', prompt);
      expect(await fixture.page.$eval('[data-composer] button[aria-label="Loading models..."]', (element) => (element as HTMLButtonElement).disabled)).toBe(true);
      expect(await fixture.page.$eval('[data-composer]', (element) => element.textContent)).not.toContain('Loading models...');
      await fixture.page.$eval('[data-composer] textarea', (element) => element.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true })));
      expect((await client.listChats()).sessions.find((chat) => chat.id === chatId)?.thinkingMode).toBe('high');
      await fixture.page.evaluate(() => document.dispatchEvent(new Event('release-remote-catalog')));
      await app.waitForButtonEnabled('Send message');
      await app.clickButton('Send message');
      const invocation = await fakeProviders.openAi.waitForRequest({ lastUserText: prompt });
      expect(invocation.body.reasoning_effort).toBe('high');
      await app.waitForAssistantMessageContaining(`echo:${prompt}`);
      await app.waitForChatProcessing(false);
    }
    fixture.assertNoBrowserErrors();
  }, { executionBackend: 'remote-controller-dials' });
}, 90_000);

test('hydrated native conversational chats send during unvalidated rediscovery after executor replacement', async () => {
  const environment = await startScriptedClaudeTestEnvironment();
  environment.model.scriptTurn([claudeText('Synthetic hydrated native seed reply')]);
  environment.model.scriptTurn([claudeText('Synthetic native rediscovery reply')]);
  await withE2eFixture('executor-hydrated-native-catalog', async (fixture) => {
    const { client, executionDirs } = fixture.integration;
    const chatId = fixture.integration.newChatId();
    const started = await client.startChat(liveClaudeStartRequest({
      chatId, projectPath: executionDirs.project, command: 'Synthetic hydrated native seed',
      permissionMode: 'bypassPermissions',
    }));
    await client.waitForTurnTerminal(chatId, started.turnId);
    await fixture.page.evaluateOnNewDocument(installRemoteCatalogGate, { executorId: client.executorId, holdInitially: false });
    const initialCatalog = fixture.page.waitForResponse((response) => {
      const url = new URL(response.url());
      return url.pathname === '/api/v1/models' && url.searchParams.get('executorId') === client.executorId && response.ok();
    });
    const app = new SpaDriver(fixture.page, fixture.integration);
    await app.openChat(chatId);
    await fixture.waitForSpaWebSocket();
    await initialCatalog;
    const prompt = 'Synthetic native send during catalog rediscovery';
    await app.fill('[data-composer] textarea', prompt);
    await app.waitForButtonEnabled('Send message');

    await fixture.page.evaluate(() => document.dispatchEvent(new Event('hold-remote-catalog')));
    await fixture.integration.crashAndRestartExecutorWorker();
    await fixture.page.waitForFunction(() => document.documentElement.dataset.remoteCatalogPending === 'true');
    await app.waitForButtonEnabled('Send message');
    expect(await fixture.page.$('[data-composer] button[aria-label="Loading models..."]')).toBeNull();
    expect(await fixture.page.$('[data-composer-availability-notice]')).toBeNull();

    const cursor = client.markEvents();
    await app.clickButton('Send message');
    await client.waitForCommittedUserInput(chatId, prompt, { afterIndex: cursor });
    expect((await client.waitForTurnTerminal(chatId, undefined, { afterIndex: cursor })).type).toBe('agent-run-finished');
    const releasedCatalog = fixture.page.waitForResponse((response) => {
      const url = new URL(response.url());
      return url.pathname === '/api/v1/models' && url.searchParams.get('executorId') === client.executorId
        && (response.status() === 200 || response.status() === 304);
    });
    await fixture.page.evaluate(() => document.dispatchEvent(new Event('release-remote-catalog')));
    await releasedCatalog;
    fixture.assertNoBrowserErrors();
    environment.model.assertSettled();
  }, { executionBackend: 'remote-controller-dials', serverEnvironment: environment.serverEnvironment })
    .finally(() => environment.dispose());
}, 90_000);

test('editing a remote schedule preserves its saved endpoint across failed discovery and Retry', async () => {
  await withE2eFixture('executor-saved-schedule-catalog', async (fixture) => {
    const { client, executionDirs, directAgents } = fixture.integration;
    const provider = directAgents.anthropic.provider;
    const target = {
      type: 'new-chat' as const, executorId: client.executorId, agentId: 'claude',
      projectPath: executionDirs.project, model: provider.model,
      apiProviderId: provider.providerId, modelEndpointId: provider.endpointId, modelProtocol: provider.protocol,
      permissionMode: 'default' as const, thinkingMode: 'none' as const,
      agentSettingsById: {}, tags: [], preambleChoice: { mode: 'defaults' as const },
    };
    const scheduledAt = new Date(Date.now() + 86_400_000);
    scheduledAt.setUTCSeconds(0, 0);
    await client.createScheduledPrompt({ expectedRevision: (await client.getScheduledPrompts()).revision,
      scheduledPrompt: { prompt: 'Synthetic saved remote schedule', target,
        schedule: { type: 'once', runAtUtc: scheduledAt.toISOString() } } });
    await fixture.page.evaluateOnNewDocument((executorId) => {
      const originalFetch = globalThis.fetch.bind(globalThis);
      Object.defineProperty(globalThis, 'fetch', { configurable: true, writable: true,
        value: (input: RequestInfo | URL, init?: RequestInit) => {
          const url = new URL(input instanceof Request ? input.url : String(input), location.href);
          if (url.pathname === '/api/v1/models' && url.searchParams.get('executorId') === executorId
            && document.documentElement.dataset.allowRemoteCatalog !== 'true') {
            return Promise.resolve(new Response('{}', { status: 503, headers: { 'content-type': 'application/json' } }));
          }
          return originalFetch(input, init);
        },
      });
    }, client.executorId);
    const app = new SpaDriver(fixture.page, fixture.integration);
    await app.open();
    await fixture.waitForSpaWebSocket();
    await app.clickButton('More actions');
    await app.waitForMenuItemEnabled('Scheduled prompts');
    await app.clickMenuItem('Scheduled prompts');
    await fixture.page.waitForSelector('article button[aria-label^="Edit "]:not(:disabled)');
    await clickOnNextFrame(fixture.page, 'article button[aria-label^="Edit "]');
    await app.waitForButtonEnabled('Destination');
    await app.clickButton('Destination');
    await app.waitForText('Failed to fetch model catalog: 503');
    await fixture.page.evaluate(() => { document.documentElement.dataset.allowRemoteCatalog = 'true'; });
    await app.clickButton('Retry', { last: true });
    await app.fill('#scheduled-prompt-name', 'Retry remote catalog');
    await app.waitForButtonEnabled('Save');
    await app.clickButton('Save', { last: true });
    await app.waitForText('Saved');
    expect((await client.getScheduledPrompts()).prompts[0]?.target).toMatchObject(target);
    fixture.assertNoBrowserErrors();
  }, { executionBackend: 'remote-controller-dials', projectRoots: 'separate' });
}, 90_000);

test('late remote catalog discovery preserves a schedule retargeted to Local', async () => {
  await withE2eFixture('executor-schedule-retarget', async (fixture) => {
    const { client, dirs, executionDirs, directAgents } = fixture.integration;
    await client.put(`/api/v1/api-provider-assignments?executorId=local&apiProviderId=${directAgents.openAi.provider.providerId}`, {});
    const provider = directAgents.anthropic.provider;
    const target = {
      type: 'new-chat' as const, executorId: client.executorId, agentId: 'claude',
      projectPath: executionDirs.project, model: provider.model,
      apiProviderId: provider.providerId, modelEndpointId: provider.endpointId, modelProtocol: provider.protocol,
      permissionMode: 'default' as const, thinkingMode: 'none' as const,
      agentSettingsById: {}, tags: [], preambleChoice: { mode: 'defaults' as const },
    };
    const scheduledAt = new Date(Date.now() + 86_400_000);
    scheduledAt.setUTCSeconds(0, 0);
    await client.createScheduledPrompt({ expectedRevision: (await client.getScheduledPrompts()).revision,
      scheduledPrompt: { prompt: 'Synthetic retargeted schedule', target,
        schedule: { type: 'once', runAtUtc: scheduledAt.toISOString() } } });
    await fixture.page.evaluateOnNewDocument((executorId) => {
      const originalFetch = globalThis.fetch.bind(globalThis);
      let release = () => {};
      const gate = new Promise<void>(resolve => { release = resolve; });
      document.addEventListener('release-remote-catalog', () => release());
      Object.defineProperty(globalThis, 'fetch', { configurable: true, writable: true,
        value: async (input: RequestInfo | URL, init?: RequestInit) => {
          const url = new URL(input instanceof Request ? input.url : String(input), location.href);
          if (url.pathname !== '/api/v1/models' || url.searchParams.get('executorId') !== executorId) {
            return originalFetch(input, init);
          }
          document.documentElement.dataset.remoteCatalogPending = 'true';
          await gate;
          const response = await originalFetch(input, init);
          document.documentElement.dataset.remoteCatalogReleased = 'true';
          return response;
        },
      });
    }, client.executorId);
    const app = new SpaDriver(fixture.page, fixture.integration);
    await app.open();
    await fixture.waitForSpaWebSocket();
    await app.clickButton('More actions');
    await app.waitForMenuItemEnabled('Scheduled prompts');
    await app.clickMenuItem('Scheduled prompts');
    await fixture.page.waitForSelector('article button[aria-label^="Edit "]:not(:disabled)');
    await clickOnNextFrame(fixture.page, 'article button[aria-label^="Edit "]');
    await app.waitForButtonEnabled('Destination');
    await app.clickButton('Destination');
    await fixture.page.waitForFunction(() => document.documentElement.dataset.remoteCatalogPending === 'true');
    await selectExecutor(fixture.page, '[role="dialog"] [data-executor-picker]', 'Local');
    await app.fill('#scheduled-project-path', dirs.project);
    await app.openAgentModels('Chat Completions');
    await selectModelOption(fixture.page, 'Integration Echo');
    await fixture.page.evaluate(() => document.dispatchEvent(new Event('release-remote-catalog')));
    await fixture.page.waitForFunction(() => document.documentElement.dataset.remoteCatalogReleased === 'true');
    await app.waitForDialogButtonEnabled('Save');
    expect(await fixture.page.$eval('#scheduled-project-path', element => (element as HTMLInputElement).value)).toBe(dirs.project);
    await app.clickButton('Save', { last: true });
    await app.waitForText('Saved');
    const saved = (await client.getScheduledPrompts()).prompts[0]?.target;
    expect(saved).toMatchObject({ type: 'new-chat', projectPath: dirs.project,
      agentId: 'direct-openai-compatible', apiProviderId: directAgents.openAi.provider.providerId });
    expect(saved?.type === 'new-chat' && (saved.executorId ?? 'local')).toBe('local');
    fixture.assertNoBrowserErrors();
  }, { executionBackend: 'remote-controller-dials', projectRoots: 'separate' });
}, 90_000);

test('new and scheduled chats retain input and require Retry after cached remote catalog discovery fails', async () => {
  await withE2eFixture('executor-draft-catalog', async (fixture) => {
    const { client, dirs } = fixture.integration;
    await fixture.page.evaluateOnNewDocument((executorId) => {
      const originalFetch = globalThis.fetch.bind(globalThis);
      const guardedFetch = (input: RequestInfo | URL, init?: RequestInit) => {
        const url = new URL(input instanceof Request ? input.url : String(input), location.href);
        if (url.pathname === '/api/v1/models' && url.searchParams.get('executorId') === executorId && document.documentElement.dataset.rejectRemoteCatalog === 'true') {
          return Promise.resolve(new Response('{}', { status: 503, headers: { 'content-type': 'application/json' } }));
        }
        return originalFetch(input, init);
      };
      Object.defineProperty(globalThis, 'fetch', { configurable: true, writable: true, value: guardedFetch });
    }, client.executorId);
    const app = new SpaDriver(fixture.page, fixture.integration);
    await app.open();
    await fixture.waitForSpaWebSocket();

    for (const kind of ['new', 'scheduled'] as const) {
      if (kind === 'new') await app.clickButton('New Chat');
      else {
        await app.clickButton('More actions');
        await app.waitForMenuItemEnabled('Scheduled prompts');
        await app.clickMenuItem('Scheduled prompts');
        await app.waitForButtonEnabled('New');
        await app.clickButton('New');
        await app.waitForButtonEnabled('Destination');
        await app.clickButton('Destination');
      }
      await fixture.page.waitForSelector('[role="dialog"] [data-slot="model-selector-trigger"]:not(:disabled)');
      await selectExecutor(fixture.page, '[role="dialog"] [data-executor-picker]', 'Integration worker');
      await app.openAgentModels('Chat Completions');
      await selectModelOption(fixture.page, 'Integration Echo');
      const pathSelector = kind === 'new' ? '[role="dialog"] input[aria-label="Project Path"]' : '#scheduled-project-path';
      const promptSelector = kind === 'new' ? '[role="dialog"] textarea[placeholder="How can I help you today?"]' : '#scheduled-prompt-text';
      const submitLabel = kind === 'new' ? 'Start session' : 'Save';
      const prompt = `Synthetic ${kind} prompt held across catalog failure`;
      await app.fill(pathSelector, dirs.project);
      if (kind === 'scheduled') await app.clickButton('Prompt');
      if (kind === 'scheduled') await pasteEditorText(fixture, promptSelector, prompt);
      else await app.fill(promptSelector, prompt);
      await app.waitForDialogButtonEnabled(submitLabel);

      await fixture.page.evaluate(() => { document.documentElement.dataset.rejectRemoteCatalog = 'true'; });
      await fixture.integration.crashAndRestartExecutorWorker();
      if (kind === 'scheduled') await app.clickButton('Destination');
      await app.waitForText('Failed to fetch model catalog: 503');
      expect(await fixture.page.evaluate((label) => [...document.querySelectorAll<HTMLButtonElement>('[role="dialog"] button')].find((button) => (button.getAttribute('aria-label') || button.textContent)?.trim() === label)?.disabled, submitLabel)).toBe(true);
      if (kind === 'scheduled') await app.clickButton('Prompt');
      expect(await fixture.page.$eval(promptSelector, (element, scheduled) => element.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', ctrlKey: scheduled, bubbles: true, cancelable: true })), kind === 'scheduled')).toBe(false);
      expect(await fixture.page.$eval(promptSelector, (element) => element instanceof HTMLTextAreaElement ? element.value : element.textContent)).toBe(prompt);
      expect((await client.listChats()).sessions).toHaveLength(kind === 'new' ? 0 : 1);
      expect((await client.getScheduledPrompts()).prompts).toHaveLength(0);

      await fixture.page.evaluate(() => { document.documentElement.dataset.rejectRemoteCatalog = 'false'; });
      if (kind === 'scheduled') await app.clickButton('Destination');
      await app.clickButton('Retry', { last: true });
      await app.waitForDialogButtonEnabled(submitLabel);
      await app.clickButton(submitLabel, { last: true });
      if (kind === 'new') {
        await app.waitForAssistantMessageContaining(`echo:${prompt}`);
        await app.waitForChatProcessing(false);
      } else {
        await app.waitForText('Saved');
        expect((await client.getScheduledPrompts()).prompts[0]?.target).toMatchObject({ executorId: client.executorId });
      }
    }
    fixture.assertNoBrowserErrors();
  }, { executionBackend: 'remote-controller-dials' });
}, 90_000);

test('a failed model catalog shows a retryable notice above the Git tray and unchanged composer', async () => {
  await withE2eFixture('catalog-failure-notice', async (fixture) => {
    const { client, directAgents, dirs } = fixture.integration;
    const projectPath = join(dirs.project, 'catalog-failure-repository');
    await mkdir(projectPath);
    await initializeFixtureRepository(projectPath);
    const chatId = fixture.integration.newChatId();
    const started = await client.startDirectChat({ chatId, projectPath, content: 'Synthetic catalog failure seed', agent: directAgents.openAi });
    await client.waitForTurnTerminal(chatId, started.turnId);
    await fixture.page.evaluateOnNewDocument(() => {
      const originalFetch = globalThis.fetch.bind(globalThis);
      const failingFetch = async (input: RequestInfo | URL, init?: RequestInit) => {
        const url = new URL(input instanceof Request ? input.url : String(input), location.href);
        if (url.pathname === '/api/v1/models' && document.documentElement.dataset.repairCatalog !== 'true') {
          return new Response('{}', { status: 502, headers: { 'Content-Type': 'application/json' } });
        }
        return originalFetch(input, init);
      };
      Object.defineProperty(globalThis, 'fetch', { configurable: true, writable: true, value: failingFetch });
    });
    const app = new SpaDriver(fixture.page, fixture.integration);
    await app.setViewport(1_440, 900);
    await app.openChat(chatId);
    await fixture.waitForSpaWebSocket();
    const notice = '[data-conversation-panel-composer-anchor="true"] [data-composer-availability-notice="catalog-failed"]';
    const trayChildren = () => fixture.page.evaluate(() => document.querySelector('[data-conversation-panel-status-anchor]')?.children.length ?? -1);
    const composerHeight = () => fixture.page.$eval('[data-composer]', (element) => element.getBoundingClientRect().height);

    await fixture.page.waitForSelector(notice, { timeout: 20_000 });
    expect(await fixture.page.$eval(notice, (element) => element.textContent)).toContain('Failed to load model catalog');
    expect(await fixture.page.$eval('[data-composer]', (element, selector) => element.querySelector(selector) === null, notice)).toBe(true);
    await fixture.page.waitForFunction(() => (document.querySelector('[data-conversation-panel-status-anchor]')?.children.length ?? 0) > 0, { timeout: 20_000 });
    expect(await trayChildren()).toBeGreaterThan(0);
    const failedHeight = await composerHeight();

    await fixture.page.evaluate(() => { document.documentElement.dataset.repairCatalog = 'true'; });
    await fixture.page.$eval(`${notice} button`, (button) => (button as HTMLButtonElement).click());
    await fixture.page.waitForFunction((selector) => !document.querySelector(selector), { timeout: 20_000 }, notice);
    await fixture.page.waitForFunction(() => (document.querySelector('[data-conversation-panel-status-anchor]')?.children.length ?? 0) > 0, { timeout: 20_000 });
    expect(await composerHeight()).toBe(failedHeight);
    fixture.assertNoBrowserErrors();
  });
}, 60_000);
