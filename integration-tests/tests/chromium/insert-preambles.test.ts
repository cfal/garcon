import { expect, test } from 'bun:test';
import { expect as browserExpect } from 'playwright/test';
import type { ChatPreambleSelectionTargetResponse } from '../../../contract/chat-preamble-selection-contracts.js';
import type { PreamblesSnapshot } from '../../../contract/preambles.js';
import { withChromiumFixture, type ChromiumFixture } from '../../support/chromium-fixture.js';
import { codexAssistantMessage } from '../../support/fake-codex-model.js';
import { liveCodexStartRequest } from '../../support/live-codex.js';
import { setViewport } from '../../support/preamble-dialog.js';
import { startScriptedCodexTestEnvironment } from '../../support/scripted-codex.js';

async function addToNewChat({ page, integration }: ChromiumFixture) {
  const gate = Promise.withResolvers<void>();
  await page.route('**/api/v1/preambles/selection-preview', async route => {
    await gate.promise;
    await route.continue();
  }, { times: 1 });
  await page.goto(integration.garcon.baseUrl);
  await page.getByRole('button', { name: 'New Chat', exact: true }).first().click();
  const input = page.getByPlaceholder('How can I help you today?');
  await page.locator('[data-slot="new-chat-preambles-loading-icon"]').waitFor();
  await input.fill('/s amp');
  await input.press('Enter');
  await browserExpect(page.locator('[data-slot="attached-preamble"]')).toContainText(['garcon-amp']);
  gate.resolve();
  await page.locator('[data-slot="new-chat-preambles-loading-icon"]').waitFor({ state: 'hidden' });
  await browserExpect(page.locator('[data-slot="attached-preamble"]')).toContainText(['garcon-amp']);
  await browserExpect(input).toHaveValue('');
}

test('adds scripts in a new chat and with run, steer and queue', async () => {
  const environment = await startScriptedCodexTestEnvironment();
  try {
    await withChromiumFixture('insert-preambles', async fixture => {
      await addToNewChat(fixture);
      const { integration, page } = fixture;
      const { client } = integration;
      const catalog = await client.get<PreamblesSnapshot>('/api/v1/preambles');
      const scripts = ['amp', 'task', 'ticket'].map(name => {
        const title = 'garcon-' + name;
        const script = catalog.preambles.find(entry => entry.title === title);
        if (!script) throw new Error('Missing ' + title);
        return script.id;
      });
      for (const route of ['run', 'steer', 'queue'] as const) {
        const chatId = integration.newChatId();
        const reply = [codexAssistantMessage('Synthetic first response.')];
        const held = route === 'run' ? null : environment.model.scriptHeldTurn(reply);
        if (!held) environment.model.scriptTurn(reply);
        environment.model.scriptTurn([codexAssistantMessage('Synthetic follow-up response.')]);
        const started = await client.startChat({
          ...liveCodexStartRequest({ chatId, projectPath: integration.dirs.project, command: 'Synthetic initial request.' }),
          orderedPreambleIds: [],
        });
        if (held) await held.requested;
        else await client.waitForTurnTerminal(chatId, started.turnId);
        if (route === 'queue') {
          await setViewport(page, await page.context().newCDPSession(page),
            { name: 'phone', width: 390, height: 844, touch: true });
        }
        const selection = async () => (await client.get<ChatPreambleSelectionTargetResponse>(
          '/api/v1/chats/preambles?chatId=' + chatId,
        )).selection.orderedPreambleIds;
        await page.goto(integration.garcon.baseUrl + '/chat/' + chatId);
        const input = page.locator('[data-composer] textarea[data-composer-plain-input]').first();
        const chips = page.locator('[data-composer] [data-slot="attached-preamble"]');
        const send = page.getByRole('button', { name: held ? 'Queue message' : 'Send message', exact: true });
        await browserExpect(send).toBeVisible({ timeout: 20_000 });
        if (route === 'queue') {
          for (const name of ['amp', 'task', 'ticket']) {
            await page.getByRole('button', { name: 'More composer actions' }).click();
            await page.getByRole('menuitem', { name: /Add to message/ }).click();
            const palette = page.getByRole('dialog', { name: 'Add to message' });
            await palette.getByRole('option', { name: new RegExp('^Script snippet ' + name + '\\b') }).click();
            await palette.waitFor({ state: 'detached' });
          }
        } else {
          for (const [index, name] of ['amp', 'task', 'ticket'].entries()) {
            await input.fill('/s ' + name);
            await input.press('Enter');
            await browserExpect(chips).toHaveCount(index + 1);
          }
        }
        await browserExpect(chips).toHaveCount(3);
        await browserExpect(send).toBeDisabled();
        const text = 'Synthetic follow-up request.';
        await input.fill(text);
        if (route === 'run') {
          await page.reload();
          await browserExpect(chips).toHaveCount(3);
          await browserExpect(input).toHaveValue(text);
        }
        const endpoint = '**/api/v1/chats/' + (route === 'queue' ? 'queue/entries' : route);
        let expectedScripts = scripts;
        if (route === 'steer') {
          await input.fill('/help');
          await fixture.withExpectedConsoleErrors([/Failed to load resource: .* 422.*/], async () => {
            const refused = page.waitForResponse(endpoint);
            await input.press('Control+Enter');
            const rejection = await refused;
            expect(rejection.status()).toBe(422);
            expect(await rejection.json()).toMatchObject({ errorCode: 'PREAMBLE_SLASH_COMMAND_BLOCKED' });
            await browserExpect(input).toBeEditable();
          });
          await browserExpect(chips).toHaveCount(3);
          await browserExpect(input).toHaveValue('/help');
          await input.fill(text);
          expect(await selection()).toEqual(scripts);
          await chips.nth(1).getByRole('button').click();
          await browserExpect(chips).toHaveCount(2);
          expectedScripts = [scripts[0], scripts[2]];
          await browserExpect.poll(selection).toEqual(expectedScripts);
        } else expect(await selection()).toEqual([]);
        const response = page.waitForResponse(endpoint);
        if (route === 'steer') await input.press('Control+Enter');
        else await send.click();
        const accepted = await response;
        expect(accepted.request().postDataJSON().addPreambleIds).toEqual(expectedScripts);
        expect(accepted.ok()).toBeTrue();
        await browserExpect(chips).toHaveCount(0);
        await browserExpect(input).toHaveValue('');
        expect(await selection()).toEqual(expectedScripts);
        if (route === 'queue') {
          await browserExpect(page.locator('[data-slot="preamble-selection-changed-label"]')).toHaveCount(1);
        }
        held?.release();
        await browserExpect.poll(() => environment.model.requests().at(-1)?.lastUserText,
          { timeout: 20_000 }).toContain(text);
        const received = environment.model.requests().at(-1)!.lastUserText;
        const markers = route === 'steer'
          ? ['# Garcon-Amp', '# Garcon Ticket', text]
          : ['# Garcon-Amp', '# Garcon Task', '# Garcon Ticket', text];
        for (const marker of markers) {
          expect(received.split(marker).length - 1).toBe(1);
        }
        if (route === 'steer') expect(received).not.toContain('# Garcon Task');
        await browserExpect(page.locator('[data-slot="preamble-application-label"]')).toHaveCount(1);
      }
      fixture.assertNoBrowserErrors();
    }, undefined, { serverEnvironment: environment.serverEnvironment, prepareWorkspace: environment.prepareWorkspace });
  } finally {
    await environment.dispose();
  }
}, 120_000);
