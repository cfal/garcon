import { expect, test } from 'bun:test';
import { mkdir } from 'node:fs/promises';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { withChromiumFixture } from '../../support/chromium-fixture.js';
import { collapseCanonicalFilesWindow } from '../../support/chromium-workspace.js';
import { UserMessage } from '../../../contract/chat-types.js';
import type { TicketCommandOutcome } from '../../../contract/garcon-ticket-result.js';
import { parseTicketWriteResult } from '../../../contract/ticket-records.js';
import { parseTicketBootstrap } from '../../../contract/ticket-responses.js';
import type { IntegrationFixture } from '../../support/integration-fixture.js';
import { LedgerFixture } from '../../support/ledger-fixture.js';
import { restartWithSeededChat } from '../../support/persisted-chat.js';

async function seedHistoricalTicketNotice(fixture: IntegrationFixture) {
  const chatId = fixture.newChatId();
  const instruction = 'Synthetic source navigation instruction.';
  const { agentId, provider } = fixture.directAgents.openAi;
  await restartWithSeededChat(fixture, chatId, {
    agentId, model: provider.model, apiProviderId: provider.providerId,
    modelEndpointId: provider.endpointId, modelProtocol: provider.protocol,
  });
  const { storeId } = parseTicketBootstrap(await fixture.client.get('/api/v1/tickets/bootstrap'));
  const payload = { action: 'create', input: { title: 'Synthetic source ticket', project: 'Release' } } as const;
  const { ticket } = parseTicketWriteResult(await fixture.client.post('/api/v1/tickets/mutate', {
    requestId: crypto.randomUUID(), expectedStoreId: storeId, payload,
  }));
  await fixture.restartGarcon({ beforeStart: async () => {
    const ledger = new LedgerFixture(join(fixture.dirs.workspace, 'transcript-ledgers'));
    try {
      const at = '2026-01-01T00:00:00.000Z';
      const view = ledger.currentView(chatId);
      const viewId = view?.viewId ?? crypto.randomUUID();
      if (!view) ledger.initializeCurrentView(chatId, { viewId, createdAt: at, contentStartOrdinal: 1 });
      const ref = 'synthetic-source';
      const requestOrdinal = ledger.append(chatId, viewId, [
        { kind: 'user-input', at, detail: {
          clientMessageId: crypto.randomUUID(), message: new UserMessage(at, instruction),
          attachments: [], steer: false, preambleBoundary: null, preamblePrefixReceipt: null,
        } },
        { kind: 'notice', at, message: 'Agent requested ticket management', detail: {
          type: 'ticket-command-request', command: { type: 'ticket', ref, payload },
        } },
      ]);
      const detail = {
        type: 'ticket-command-outcome', command: 'create', ref, requestViewId: viewId, requestOrdinal,
        status: 'ok', ticketId: ticket.id, revision: ticket.revision,
      } satisfies TicketCommandOutcome;
      ledger.append(chatId, viewId, [
        { kind: 'notice', at, message: 'Ticket command', detail },
        { kind: 'run-ended', at, origin: 'provider', outcome: 'finished' },
      ]);
    } finally {
      ledger.close();
    }
  } });
  await fixture.client.updateSessionName(chatId, instruction);
  return { chatId, ticketId: ticket.id };
}

for (const width of [1440, 390]) {
  test(`ticket notices open the exact ticket repeatedly without losing the chat draft at ${width}px`, async () => {
    await withChromiumFixture(`ticket-notice-${width}`, async ({ page, integration, assertNoBrowserErrors }) => {
      const { chatId, ticketId } = await seedHistoricalTicketNotice(integration);
      await page.goto(`${integration.garcon.baseUrl}/chat/${chatId}`);
      await collapseCanonicalFilesWindow(page);
      await page.setViewportSize({ width, height: 900 });
      const composer = page.locator('textarea:visible');
      await composer.fill('Synthetic retained notice draft.');
      const notice = page.locator('[data-ticket-command="create"]');
      await notice.waitFor();
      expect((await notice.innerText()).trim()).toBe(`Created ticket ${ticketId}`);
      expect(await page.getByText('Ticket command', { exact: true }).count()).toBe(0);
      const link = notice.getByRole('link', { name: ticketId, exact: true });
      expect(await link.getAttribute('href')).toBe(`/?ticket=${ticketId}`);
      const bounds = await notice.boundingBox();
      expect(bounds!.width).toBeGreaterThan(0);
      expect(bounds!.x + bounds!.width).toBeLessThanOrEqual(width);
      const artifacts = new URL('../../artifacts/chromium', import.meta.url);
      await mkdir(artifacts, { recursive: true });
      await page.screenshot({ path: fileURLToPath(new URL(`ticket-notice-${width}.png`, artifacts)) });
      for (let click = 0; click < 2; click++) {
        await link.click();
        const detail = page.getByRole('region', { name: 'Ticket details', exact: true });
        await detail.waitFor();
        expect(await detail.getByRole('heading', { name: 'Synthetic source ticket', exact: true }).count()).toBe(1);
        expect(new URL(page.url()).pathname).toBe(`/chat/${chatId}`);
        if (width < 600) await page.getByRole('button', { name: 'Close Tickets', exact: true }).click();
        else await page.getByRole('tab', { name: 'Synthetic source navigation instruction.', exact: true }).click();
        await notice.waitFor();
        expect(await composer.inputValue()).toBe('Synthetic retained notice draft.');
      }
      assertNoBrowserErrors();
    });
  });
}
