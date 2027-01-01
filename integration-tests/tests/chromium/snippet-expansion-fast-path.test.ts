import { expect, test } from 'bun:test';
import type { WebSocket as BrowserWebSocket, WebSocketRoute } from 'playwright';
import { expect as browserExpect } from 'playwright/test';
import type { PreamblesMutationResponse, PreamblesSnapshot } from '../../../contract/preambles.js';
import { withChromiumFixture } from '../../support/chromium-fixture.js';

function pathnameOf(url: string): string {
  return new URL(url).pathname;
}

test('expands eligible snippets/preambles locally, skips project preflight on fallbacks, and picks up WS edits', async () => {
  await withChromiumFixture('snippet-expansion-fast-path', async (fixture, phase) => {
    const { page, integration } = fixture;
    const { client } = integration;

    let expandCalls = 0;
    let projectResolveCalls = 0;
    let preambleGetRequests = 0;
    let preambleGetDone = 0;
    page.on('request', (request) => {
      const pathname = pathnameOf(request.url());
      if (pathname === '/api/v1/preambles/expand') expandCalls += 1;
      if (pathname === '/api/v1/projects/resolve') projectResolveCalls += 1;
      if (request.method() !== 'GET') return;
      if (pathname === '/api/v1/preambles') preambleGetRequests += 1;
    });
    page.on('response', (response) => {
      if (response.request().method() !== 'GET' || !response.ok()) return;
      const pathname = pathnameOf(response.url());
      if (pathname === '/api/v1/preambles') preambleGetDone += 1;
    });

    let preambleSnapshot = await client.get<PreamblesSnapshot>('/api/v1/preambles');
    const createNamedPreamble = async (snippetShortName: string, title: string, content: string, defaultArguments = '') => {
      const response = await client.post<PreamblesMutationResponse>('/api/v1/preambles', {
        expectedRevision: preambleSnapshot.revision,
        preamble: {
          enabled: false,
          title,
          snippetShortName,
          content, defaultArguments,
          scope: { type: 'global' },
        },
      });
      preambleSnapshot = response.snapshot;
      return preambleSnapshot.preambles.find((entry) => entry.snippetShortName === snippetShortName)!;
    };
    const localReview = await createNamedPreamble('local_review', 'local_review', 'Review {{arguments}} for {{chat_id}}', 'open PRs');
    await createNamedPreamble('path_review', 'path_review', 'Review in {{project_path}}');
    const dateReview = await createNamedPreamble('date_review', 'date_review', 'Summary on {{current_date}}');
    const localCtx = await createNamedPreamble(
      'local_ctx',
      'Local context',
      'Static context for {{chat_id}} with literal \\{{arguments}}',
    );
    await createNamedPreamble(
      'manual_ctx',
      'Manual context',
      'Context for {{chat_id}} on {{current_date}}',
    );

    const chatId = integration.newChatId();
    const turn = await client.startDirectChat({
      chatId,
      content: 'Synthetic fast-path conversation.',
      projectPath: integration.executionDirs.project,
      agent: integration.directAgents.openAi,
    });
    await client.waitForTurnTerminal(chatId, turn.turnId);

    phase('Phase 1: checking immediate composer fast paths, fallbacks without project resolve, and reconnect recovery');
    let activeSocket: WebSocketRoute | undefined;
    let browserSocket: BrowserWebSocket | undefined;
    let allowConnect = true;
    page.on('websocket', (socket) => {
      browserSocket = socket;
    });
    await page.routeWebSocket(/\/ws(?:\?|$)/, (socket) => {
      if (!allowConnect) {
        socket.close({ code: 1000, reason: 'Synthetic offline interval' });
        return;
      }
      activeSocket = socket;
      socket.connectToServer();
    });
    await page.goto(`${integration.garcon.baseUrl}/chat/${encodeURIComponent(chatId)}`);
    const composer = page.getByPlaceholder('Reply...', { exact: true });
    await browserExpect(composer).toBeVisible();
    const runSlashCommand = async (command: string, expectedValue: string | RegExp) => {
      await composer.fill(command);
      await composer.press('Enter');
      await browserExpect(composer).toHaveValue(expectedValue);
    };

    await composer.pressSequentially(';;');
    const palette = page.getByRole('dialog', { name: 'Add to message', exact: true });
    const localOption = palette.getByRole('option', { name: /^(?:Text snippet|Script snippet) local_review\b/ });
    await localOption.waitFor();
    await browserExpect.poll(() => preambleGetDone >= 1).toBe(true);

    expandCalls = 0;
    projectResolveCalls = 0;
    await localOption.click();
    const argsDialog = page.getByRole('dialog', {
      name: 'local_review',
      exact: true,
    });
    await browserExpect(argsDialog.getByRole('textbox', { name: 'Arguments', exact: true })).toHaveValue(
      'open PRs',
    );
    await argsDialog.getByRole('button', { name: 'Add', exact: true }).click();
    await browserExpect(composer).toHaveValue(`Review open PRs for ${chatId}`);
    expect(expandCalls).toBe(0);
    expect(projectResolveCalls).toBe(0);

    await runSlashCommand('/s local_ctx', `Static context for ${chatId} with literal {{arguments}}`);
    expect(expandCalls).toBe(0);
    expect(projectResolveCalls).toBe(0);

    await runSlashCommand('/s path_review', `Review in ${integration.executionDirs.project}`);
    expect(expandCalls).toBe(1);
    expect(projectResolveCalls).toBe(0);

    await runSlashCommand('/s manual_ctx', new RegExp(`^Context for ${chatId} on \\d{4}-\\d{2}-\\d{2}$`));
    expect(expandCalls).toBe(2);
    expect(projectResolveCalls).toBe(0);

    if (!activeSocket || !browserSocket) throw new Error('Browser socket did not connect');
    allowConnect = false;
    preambleGetRequests = 0;
    preambleGetDone = 0;
    const closed = new Promise<void>((resolve) => browserSocket!.once('close', () => resolve()));
    activeSocket.close({ code: 1000, reason: 'Synthetic disconnect' });
    await closed;

    const updatedLocal = await client.put<PreamblesMutationResponse>('/api/v1/preambles', {
      expectedRevision: preambleSnapshot.revision,
      id: localReview.id,
      preamble: {
        enabled: false, scope: { type: 'global' }, title: 'local_review', snippetShortName: 'local_review',
        content: 'Updated {{arguments}} for {{chat_id}}',
        defaultArguments: 'open PRs',
      },
    });
    preambleSnapshot = updatedLocal.snapshot;
    preambleSnapshot = (await client.put<PreamblesMutationResponse>('/api/v1/preambles', {
      expectedRevision: preambleSnapshot.revision,
      id: localCtx.id,
      preamble: {
        enabled: false,
        title: 'Local context',
        snippetShortName: 'local_ctx',
        content: 'Reconnected context for {{chat_id}}',
        scope: { type: 'global' },
      },
    })).snapshot;
    expect(preambleGetRequests).toBe(0);
    expect(preambleGetDone).toBe(0);

    allowConnect = true;
    await page.evaluate(() => window.dispatchEvent(new Event('online')));
    await browserExpect.poll(() => preambleGetDone >= 1, { timeout: 15_000 }).toBe(true);

    await composer.fill('');
    await composer.pressSequentially(';;');
    await browserExpect(palette.getByRole('option', { name: /^(?:Text snippet|Script snippet) local_review\b/ })).toContainText(
      'Updated {{arguments}} for {{chat_id}}',
    );
    await browserExpect(palette.getByRole('option', { name: /^(?:Text snippet|Script snippet) local_ctx\b/ })).toContainText(
      'Reconnected context for {{chat_id}}',
    );
    await palette.getByRole('button', { name: 'Close', exact: true }).click();
    await palette.waitFor({ state: 'detached' });

    expandCalls = 0;
    projectResolveCalls = 0;
    await runSlashCommand('/s local_review', `Updated open PRs for ${chatId}`);
    await runSlashCommand('/s local_ctx', `Reconnected context for ${chatId}`);
    expect(expandCalls).toBe(0);
    expect(projectResolveCalls).toBe(0);

    phase('Phase 2: checking scheduled prompt local expansion vs project_path fallback');
    await page.getByRole('button', { name: 'More actions', exact: true }).click();
    await page.getByRole('menuitem', { name: 'Scheduled prompts', exact: true }).click();
    const scheduledList = page.getByRole('dialog', { name: 'Scheduled Prompts', exact: true });
    await scheduledList.waitFor();
    await scheduledList.getByRole('button', { name: 'New', exact: true }).click();
    const scheduledEditor = page.getByRole('dialog', { name: 'Add Scheduled Prompt', exact: true });
    await scheduledEditor.waitFor();
    await scheduledEditor.getByRole('tab', { name: 'Destination' }).click();
    await scheduledEditor.locator('#scheduled-project-path').fill('.');
    const browserDismiss = page.locator('[data-slot="directory-browser-dismiss"]');
    if (await browserDismiss.isVisible()) await browserDismiss.click({ position: { x: 4, y: 4 } });
    await browserExpect(
      scheduledEditor.locator('[data-slot="project-path-field"] .text-status-success-foreground'),
    ).toBeVisible();

    await scheduledEditor.getByRole('tab', { name: 'Prompt' }).click();
    const scheduledPrompt = scheduledEditor.getByRole('textbox', { name: 'Prompt', exact: true });
    expandCalls = 0;
    const prompts = page.getByRole('dialog', { name: 'Add a snippet' });
    await scheduledEditor.getByRole('button', { name: 'Add a snippet', exact: true }).click();
    await prompts.getByRole('option', { name: /^(?:Text snippet|Script snippet) date_review\b/ }).click();
    await browserExpect(scheduledPrompt).toHaveText('Summary on {{current_date}}');
    expect(expandCalls).toBe(0);

    await scheduledPrompt.fill('');
    await scheduledEditor.getByRole('button', { name: 'Add a snippet', exact: true }).click();
    await prompts.getByRole('option', { name: /^(?:Text snippet|Script snippet) manual_ctx\b/ }).click();
    await browserExpect(scheduledPrompt).toHaveText('Context for {{chat_id}} on {{current_date}}');
    expect(expandCalls).toBe(0);

    await scheduledPrompt.fill('');
    await scheduledEditor.getByRole('button', { name: 'Add a snippet', exact: true }).click();
    await prompts.getByRole('option', { name: /^(?:Text snippet|Script snippet) path_review\b/ }).click();
    await browserExpect(scheduledPrompt).toHaveText(`Review in ${integration.executionDirs.project}`);
    expect(expandCalls).toBe(1);

    await scheduledEditor.getByRole('button', { name: 'Close', exact: true }).click();
    await page.getByRole('button', { name: 'Discard', exact: true }).click();
    await scheduledEditor.waitFor({ state: 'detached' });

    phase('Phase 3: a concurrent edit to a different prompt lets the user retry the draft');
    await page.getByRole('button', { name: 'More actions', exact: true }).click();
    await page.getByRole('menuitem', { name: 'Snippets', exact: true }).click();
    const manager = page.getByRole('dialog', { name: 'Snippets', exact: true });
    const edit = manager.getByRole('button', { name: 'Edit local_review', exact: true });
    const field = page.locator('.cm-content');
    const draft = 'Conflict retry {{arguments}}';
    await edit.click();
    await field.click();
    await page.keyboard.press('Control+a');
    await page.keyboard.insertText(draft);
    const save = page.getByRole('button', { name: 'Save', exact: true });
    await browserExpect(save).toBeEnabled();
    await page.route('**/api/v1/preambles', async route => {
      if (route.request().method() !== 'PUT') return route.continue();
      await client.put('/api/v1/preambles', {
        expectedRevision: preambleSnapshot.revision,
        id: dateReview.id,
        preamble: {
          enabled: false, scope: { type: 'global' }, title: 'date_review', snippetShortName: 'date_review',
          content: 'Advanced {{current_date}}',
        },
      });
      await route.continue();
    }, { times: 1 });
    await fixture.withExpectedConsoleErrors([/Failed to load resource: .*409.*/], async () => {
      const conflict = page.waitForResponse(response =>
        response.request().method() === 'PUT' && pathnameOf(response.url()) === '/api/v1/preambles',
      );
      await save.click();
      expect((await conflict).status()).toBe(409);
      await browserExpect(page.getByRole('alert')).toContainText('Review and try again');
    });
    await browserExpect(save).toBeEnabled();
    await browserExpect(field).toHaveText(draft);
    await save.click();
    await page.getByText('Saved', { exact: true }).waitFor();
    const finalSnapshot = await client.get<PreamblesSnapshot>('/api/v1/preambles');
    expect(finalSnapshot.preambles.find((entry) => entry.id === localReview.id)?.content).toBe(draft);
    fixture.assertNoBrowserErrors();
  });
}, 120_000);
