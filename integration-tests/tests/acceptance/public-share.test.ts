import { join } from 'node:path';
import { AskUserQuestionToolUseMessage, BashToolUseMessage, ToolResultMessage } from '../../../contract/chat-types.js';
import { LedgerFixture } from '../../support/ledger-fixture.js';
import { expect } from 'playwright/test';
import { journey, reviewPause } from '../../acceptance/journey.js';
import { openChat, seed } from '../../acceptance/chat.js';
import type { ShareChatResponse } from '../../../contract/share-types.js';

journey('public-share', async (fixture, show) => {
  const { page, integration: { client } } = fixture;
  const { chatId, turnId } = await seed(fixture, 'Review the project notes.');
  await client.waitForTurnTerminal(chatId, turnId);
  const privateAnswer = 'private-example-value';
  const at = '2026-01-01T00:00:00.000Z';
  await fixture.integration.restartGarcon({
    beforeStart: async () => {
      const ledger = new LedgerFixture(join(fixture.integration.dirs.workspace, 'transcript-ledgers'));
      try {
        const view = ledger.currentView(chatId)!;
        const messages = [
          new BashToolUseMessage(at, 'check', 'echo Ready'),
          new ToolResultMessage(at, 'check', { raw: 'Ready' }, false),
          new AskUserQuestionToolUseMessage(at, 'access', undefined, [{
            id: 'code', prompt: 'Access code?', options: [], allowFreeText: true, isSecret: true,
          }]),
          new ToolResultMessage(at, 'access', { answers: { code: { answers: [privateAnswer] } } }, false),
        ];
        ledger.append(chatId, view.viewId, messages.map(message => ({
          kind: 'provider-row', at, providerMeta: null, message,
        })));
      } finally {
        ledger.close();
      }
    },
  });
  expect(JSON.stringify((await fixture.integration.client.getMessages(chatId)).messages)).toContain(privateAnswer);
  await openChat(fixture, chatId);
  const draft = 'Private draft for the next review';
  await page.getByPlaceholder('Reply...', { exact: true }).fill(draft);
  await show(async () => {
    await page.getByRole('button', { name: 'Chat actions', exact: true }).last().describe('Chat actions').click();
    const shared = page.waitForResponse('**/api/v1/chats/share');
    await page.getByRole('menuitem', { name: 'Share', exact: true }).describe('Share').click();
    const { shareUrl }: ShareChatResponse = await (await shared).json();
    await expect(page.getByRole('button', { name: 'Copy Link' })).toBeVisible();
    await reviewPause(1200);
    const url = fixture.integration.garcon.baseUrl + shareUrl;
    const response = await fetch(url);
    expect(response.ok).toBe(true);
    const html = await response.text();
    expect(html).not.toContain(privateAnswer);
    expect(html).not.toContain(draft);
    const snapshot = await fetch(fixture.integration.garcon.baseUrl + '/api/v1/shared?token=' + shareUrl.split('/').at(-1));
    expect(snapshot.ok).toBe(true);
    const body = await snapshot.text();
    expect(body).not.toContain(privateAnswer);
    expect(body).toContain('Answer withheld');
    await page.goto(url);
    await expect(page.getByText('Review the project notes.', { exact: true }).last()).toBeVisible();
    await expect(page.getByText('echo:Review the project notes.', { exact: true }).last()).toBeVisible();
    await expect(page.getByPlaceholder('Reply...', { exact: true })).toHaveCount(0);
    await expect(page.getByText(/echo Ready/).first()).toBeVisible();
    expect(await page.content()).not.toContain(privateAnswer);
    expect(await page.content()).not.toContain(draft);
  });
});
