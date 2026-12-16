import { parseTicketMutationReceipt } from '../../contract/garcon-ticket-result.js';
import { enableAgentScripts, script, scriptResult } from './agent-scripts.js';
import { expect } from 'bun:test';
import { parseTicketHistoryPage } from '../../contract/ticket-responses.js';
import { parseTicketSourceResolution } from '../../contract/ticket-source-navigation.js';
import type { TicketSource } from '../../contract/tickets.js';
import type { AddChatRowRequest } from '../../contract/chat-row-contracts.js';
import type { IntegrationFixture } from './integration-fixture.js';

export function resolveTicketSource(fixture: IntegrationFixture, source: TicketSource) {
  const query = new URLSearchParams({ chatId: source.chatId,
    transcriptViewId: source.transcriptViewId, ordinal: String(source.ordinal) });
  return fixture.client.get(`/api/v1/chats/ticket-source?${query}`).then(parseTicketSourceResolution);
}

export async function createTicketSource(fixture: IntegrationFixture, laterRows = 0) {
  await enableAgentScripts(fixture, { write_tickets: 'allow' });
  const chatId = fixture.newChatId();
  const content = 'Synthetic source navigation instruction.';
  const initial = fixture.fakeProviders.openAi.holdNext({ lastUserText: content });
  const acknowledgment = fixture.fakeProviders.openAi.holdNext({});
  const turn = await fixture.client.startDirectChat({ chatId, content,
    projectPath: fixture.dirs.project, agent: fixture.directAgents.openAi });
  await initial.received;
  initial.releaseText(script('return tickets.create("Synthetic source ticket", ref="synthetic-source", project="Release")'));
  await fixture.client.waitForTurnTerminal(chatId, turn.turnId);
  const request = await acknowledgment.received;
  const result = scriptResult(request.lastUserText);
  expect(result).toMatchObject({ status: 'ok', effects: [{ kind: 'ticket_write', ref: 'synthetic-source', status: 'accepted' }] });
  const ticketId = parseTicketMutationReceipt(result.effects[0]?.receipt).ticketId;
  const cursor = fixture.client.markEvents();
  acknowledgment.releaseText('Synthetic source acknowledgment.');
  expect((await fixture.client.waitForTurnTerminal(chatId, undefined, { afterIndex: cursor })).type).toBe('agent-run-finished');
  const history = parseTicketHistoryPage(await fixture.client.get(`/api/v1/tickets/history?ticketId=${ticketId}`));
  const source = history.items[0]?.source;
  if (!source) throw new Error('Missing synthetic ticket source');
  const resolution = await resolveTicketSource(fixture, source);
  if (resolution.kind !== 'found') throw new Error('Missing synthetic visible outcome');
  for (let index = 0; index < laterRows; index++) {
    await fixture.client.post('/api/v1/chats/rows', {
      clientRequestId: `synthetic-source-row-request-${index}`,
      clientMessageId: `synthetic-source-row-message-${index}`,
      chatId, transcriptViewId: source.transcriptViewId,
      presentation: { style: 'notice' }, format: 'plain', disclosure: 'expanded',
      content: `Synthetic later row ${index}.`,
    } satisfies AddChatRowRequest);
  }
  return { chatId, ticketId, source, target: resolution.target };
}
