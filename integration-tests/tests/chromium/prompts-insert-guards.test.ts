import { expect, test } from 'bun:test';
import { expect as browserExpect } from 'playwright/test';
import { PREAMBLE_FILE_CONTEXT_SEPARATOR, type PreamblesSnapshot } from '../../../contract/preambles.js';
import { withChromiumFixture, type ChromiumFixture } from '../../support/chromium-fixture.js';
import { addLibraryPrompt } from '../../support/library-prompt.js';

async function openComposer({ page, integration }: ChromiumFixture, orderedPreambleIds: string[] = []) {
  const chatId = integration.newChatId();
  const turn = await integration.client.startDirectChat({
    chatId, content: 'First turn', orderedPreambleIds,
    projectPath: integration.executionDirs.project, agent: integration.directAgents.openAi,
  });
  await integration.client.waitForTurnTerminal(chatId, turn.turnId);
  await page.goto(integration.garcon.baseUrl + '/chat/' + chatId);
  const input = page.getByPlaceholder('Reply...', { exact: true });
  await input.waitFor();
  return { input, picker: page.getByRole('dialog', { name: 'Add to message', exact: true }) };
}

test('Start never submits later edits while a script waits for automatic prompts', async () => {
  await withChromiumFixture('start-and-edit', async fixture => {
    const { page, integration } = fixture;
    const gate = Promise.withResolvers<void>();
    await page.route('**/api/v1/preambles/selection-preview', async route => {
      await gate.promise;
      await route.continue();
    });
    await page.route('**/api/v1/chats/start', route =>
      route.fulfill({ status: 422, json: { error: 'Synthetic refusal', retryable: false } }));
    await page.goto(integration.garcon.baseUrl);
    await page.getByRole('button', { name: 'New Chat', exact: true }).first().click();
    const input = page.getByPlaceholder('How can I help you today?');
    await page.locator('[data-slot="new-chat-preambles-loading-icon"]').waitFor();
    const start = page.getByRole('button', { name: 'Start session', exact: true });
    await input.fill('original');
    await browserExpect(start).toBeEnabled();
    await input.fill('/s amp original');
    await input.press('Enter');
    await browserExpect(input).toHaveValue('original');
    await browserExpect(page.locator('[data-slot="attached-preamble"]')).toHaveCount(1);
    await browserExpect(page.locator('[data-slot="new-chat-composer"]')).toHaveAttribute('aria-busy', 'false');
    await fixture.withExpectedConsoleErrors([
      /Failed to load resource: .*422.*/, /\[SessionController\] Failed to start chat:[\s\S]*/,
    ], async () => {
      const request = page.waitForRequest('**/api/v1/chats/start');
      if (await start.isDisabled()) {
        gate.resolve();
        await start.click();
      } else {
        await start.click();
        if (await input.isVisible() && await input.isEditable()) await input.fill('Unsubmitted edit');
        gate.resolve();
      }
      expect((await request).postDataJSON().command).toBe('original');
      await page.getByPlaceholder('Reply...', { exact: true }).waitFor();
    });
  });
});

test('a failed prompt expansion preserves typed arguments for retry', async () => {
  await withChromiumFixture('retry-arguments', async fixture => {
    const { page, integration } = fixture;
    await addLibraryPrompt(integration.client, 'path', '{{project_path}} {{arguments}}');
    const { input, picker } = await openComposer(fixture);
    await input.fill('Before ;;');
    await picker.getByRole('combobox').fill('path');
    await picker.getByRole('combobox').press('Enter');
    const args = page.getByRole('textbox', { name: 'Arguments', exact: true });
    await args.fill('My changes');
    await page.route('**/api/v1/preambles/expand', route =>
      route.fulfill({ status: 503, json: { error: 'Offline', errorCode: 'INTERNAL_ERROR', retryable: true } }),
    { times: 1 });
    await fixture.withExpectedConsoleErrors([/Failed to load resource: .*503.*/], async () => {
      await args.press('Enter');
      await page.getByText(/Could not add prompt: Offline/).first().waitFor();
      await browserExpect(args).toHaveValue('My changes');
      await args.press('Enter');
      await browserExpect(input).toHaveValue(/^Before .* My changes$/);
    });
  });
});

test('a prompt that can no longer be selected can still be removed from a chat', async () => {
  await withChromiumFixture('remove-reserved', async fixture => {
    const { client } = fixture.integration;
    await addLibraryPrompt(client, 'review', 'Review');
    const snapshot = await client.get<PreamblesSnapshot>('/api/v1/preambles');
    const id = snapshot.preambles.find(p => p.snippetShortName === 'review')!.id;
    const { input, picker } = await openComposer(fixture, [id]);
    await client.put('/api/v1/preambles', {
      expectedRevision: snapshot.revision, id,
      preamble: {
        title: 'review', snippetShortName: 'review', enabled: false, scope: { type: 'global' },
        content: 'Review' + PREAMBLE_FILE_CONTEXT_SEPARATOR + 'file',
      },
    });
    await input.fill(';;');
    await picker.getByRole('button', { name: /This chat/ }).click();
    await fixture.page.locator('[data-slot="chat-preamble-selection-reserved-note"]').waitFor();
    const remove = fixture.page.getByRole('switch', { name: 'Remove review' });
    await browserExpect(remove).toBeChecked();
    await browserExpect(remove).toBeEnabled();
  });
});

test('an unavailable prompt cannot erase the current selection', async () => {
  await withChromiumFixture('unavailable-prompt', async fixture => {
    const { page, integration } = fixture;
    await addLibraryPrompt(integration.client, 'offline', 'Review');
    await page.route('**/api/v1/preambles', async route => {
      const response = await route.fetch();
      const snapshot: PreamblesSnapshot = await response.json();
      const id = snapshot.preambles.find(p => p.snippetShortName === 'offline')!.id;
      await route.fulfill({ response, json: {
        ...snapshot, textErrors: { [id]: 'File not found' },
        preambles: snapshot.preambles.map(p => p.id === id ? { ...p, content: '' } : p),
      } });
    });
    const { input, picker } = await openComposer(fixture);
    await input.fill('Keep this');
    await input.selectText();
    await page.getByRole('button', { name: 'Add to message', exact: true }).click();
    const menuItem = page.getByRole('menuitem', { name: /Add to message/ });
    if (await menuItem.isVisible()) await menuItem.click();
    await picker.getByRole('option').first().waitFor();
    await picker.getByRole('combobox').fill('offline');
    await picker.getByRole('combobox').press('Enter');
    expect(await input.inputValue()).toBe('Keep this');
  });
});

test('correcting an alias in search separates the prompt from trailing words', async () => {
  await withChromiumFixture('correct-alias', async fixture => {
    await addLibraryPrompt(fixture.integration.client, 'review', 'Review');
    const { input, picker } = await openComposer(fixture);
    await fixture.withExpectedConsoleErrors([/Failed to load resource: .*404.*/], async () => {
      await input.fill('/s reviw login');
      await input.press('Enter');
      await picker.getByRole('combobox').fill('review');
      await picker.getByRole('combobox').press('Enter');
      await browserExpect(input).toHaveValue('Review\n\nlogin');
    });
  });
});

test('the argument preview agrees with escaped tokens in the inserted text', async () => {
  await withChromiumFixture('preview-escaped', async fixture => {
    await addLibraryPrompt(fixture.integration.client, 'literal', 'Keep \\{{arguments}} then {{arguments}}');
    const { input, picker } = await openComposer(fixture);
    await input.fill(';;');
    await picker.getByRole('combobox').fill('literal');
    await picker.getByRole('combobox').press('Enter');
    const args = fixture.page.getByRole('textbox', { name: 'Arguments', exact: true });
    await args.fill('data');
    const preview = await fixture.page.locator('[data-slot="composer-arguments-preview"]').textContent();
    await args.press('Enter');
    await browserExpect(input).toHaveValue('Keep {{arguments}} then data');
    expect(preview).toBe(await input.inputValue());
  });
});

test('Escape cancels the initial alias lookup even if the draft stays identical', async () => {
  await withChromiumFixture('cancel-lookup', async fixture => {
    const { page, integration } = fixture;
    await addLibraryPrompt(integration.client, 'review', 'Review {{arguments}}');
    const gate = Promise.withResolvers<void>();
    await page.route('**/api/v1/preambles', async route => {
      await gate.promise;
      await route.continue();
    });
    const { input, picker } = await openComposer(fixture);
    const composer = page.locator('[data-composer]');
    await input.fill('/s review here');
    await input.press('Enter');
    await browserExpect(composer).toHaveAttribute('aria-busy', 'true');
    await input.press('Escape');
    await browserExpect(composer).toHaveAttribute('aria-busy', 'false');
    const loaded = page.waitForResponse('**/api/v1/preambles');
    gate.resolve();
    await loaded;
    await page.getByRole('button', { name: 'Add to message', exact: true }).click();
    const menuItem = page.getByRole('menuitem', { name: /Add to message/ });
    if (await menuItem.isVisible()) await menuItem.click();
    await picker.getByRole('option', { name: /^Prompt review/ }).waitFor();
    expect(await input.inputValue()).toBe('/s review here');
  });
});

test('closing the arguments window cancels a prompt that is still loading', async () => {
  await withChromiumFixture('cancel-insert', async fixture => {
    const { page, integration } = fixture;
    await addLibraryPrompt(integration.client, 'path', '{{project_path}} {{arguments}}');
    const { input, picker } = await openComposer(fixture);
    await input.fill('Before ;;');
    await picker.getByRole('combobox').fill('path');
    await picker.getByRole('combobox').press('Enter');
    const args = page.getByRole('textbox', { name: 'Arguments', exact: true });
    await args.fill('My changes');
    const gate = Promise.withResolvers<void>();
    await page.route('**/api/v1/preambles/expand', async route => {
      await gate.promise;
      await route.continue().catch(() => undefined);
    });
    const finished = Promise.race([
      page.waitForEvent('requestfinished', request => request.url().endsWith('/preambles/expand')),
      page.waitForEvent('requestfailed', request => request.url().endsWith('/preambles/expand')),
    ]);
    const requested = page.waitForRequest('**/api/v1/preambles/expand');
    await args.press('Enter');
    await requested;
    await browserExpect(page.getByRole('button', { name: 'Back', exact: true })).toBeDisabled();
    await page.getByRole('dialog').getByRole('button', { name: 'Close', exact: true }).click();
    await browserExpect(page.locator('[data-composer]')).toHaveAttribute('aria-busy', 'false');
    gate.resolve();
    await finished;
    expect(await input.inputValue()).toBe('Before ;;');
  });
});
