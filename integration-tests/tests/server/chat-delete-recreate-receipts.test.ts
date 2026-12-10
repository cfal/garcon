import { expect, test } from 'bun:test';
import { parseAgentTurnReceipt } from '../../../contract/agent-turn-receipt.js';
import type { ChatSessionDeletedWsMessage } from '../../../contract/ws-events.js';
import type { PrimaryWsServerMessage } from '../../../contract/ws-protocol.js';
import { assistantContents, userContents } from '../../support/chat-assertions.js';
import { GarconApiError, type GarconTestClient } from '../../support/garcon-client.js';
import { withIntegrationFixture } from '../../support/integration-fixture.js';
import { readPublicationLedger } from '../../support/ledger-publication-witness.js';

const timeoutMs = 15_000;

test('same-ID recreation preserves each turn receipt and the replacement transcript', async () => {
  await withIntegrationFixture('chat-delete-recreate-receipts', async (fixture) => {
    const { client, directAgents: { openAiResponses: agent }, fakeProviders: { openAiResponses: model } } = fixture;
    const chatId = fixture.newChatId();
    const projectPath = fixture.executionDirs.project;
    const original = { clientRequestId: 'deleted-request', clientMessageId: 'deleted-input', content: 'Synthetic deleted turn' };
    const replacement = { clientRequestId: 'replacement-request', clientMessageId: 'replacement-input', content: 'Synthetic replacement turn' };
    const next = { clientRequestId: 'replacement-next-request', clientMessageId: 'replacement-next-input', content: 'Synthetic continuation' };
    const oldResponse = model.holdNext({ lastUserText: original.content });
    const newResponse = model.holdNext({ lastUserText: replacement.content });
    const nextResponse = model.holdNext({ lastUserText: next.content });
    try {
      const old = await client.startDirectChat({ chatId, projectPath, agent, ...original });
      expect(old).toMatchObject({ chatId, clientRequestId: original.clientRequestId, status: 'accepted' });
      if (!old.turnId) throw new Error('Missing original turn ID');
      expect((await oldResponse.received).lastUserText).toBe(original.content);
      const oldView = readPublicationLedger(fixture.dirs.workspace, chatId);
      expect(inputIds(oldView)).toEqual([original.clientMessageId]);
      const oldReceipt = receiptReader(client, chatId, old.turnId);
      expect(await oldReceipt()).toMatchObject({
        state: 'pending', chatId, turnId: old.turnId, clientRequestId: original.clientRequestId,
      });

      const afterIndex = client.markEvents();
      const isDeletion = (event: PrimaryWsServerMessage): event is ChatSessionDeletedWsMessage => (
        event.type === 'chat-session-deleted' && event.chatId === chatId
      );
      const deletion = client.waitForEvent(isDeletion, 'old chat deletion', { afterIndex, timeoutMs });
      const [deleted] = await Promise.all([client.deleteChat(chatId), oldResponse.expectAbort(), deletion]);
      expect(deleted).toEqual({ success: true });
      expect((await client.listChats()).sessions.some(chat => chat.id === chatId)).toBe(false);
      const interrupted = await settledReceipt(oldReceipt);
      expect(interrupted).toMatchObject({
        state: 'interrupted', reason: 'chat-deleted', chatId, turnId: old.turnId,
        clientRequestId: original.clientRequestId,
        output: { availability: 'unavailable', reason: 'no-final-response' },
      });

      const newStart = retryWhileOwnershipTransferPending(
        () => client.startDirectChat({ chatId, projectPath, agent, ...replacement }),
      );
      const incoming = await Promise.race([newResponse.received, newStart.then(() => newResponse.received)]);
      expect(incoming.lastUserText).toBe(replacement.content);
      expect(incoming.body.previous_response_id ?? null).toBeNull();
      const newView = readPublicationLedger(fixture.dirs.workspace, chatId);
      expect(newView.viewId).not.toBe(oldView.viewId);
      expect(inputIds(newView)).toEqual([replacement.clientMessageId]);
      const fresh = await newStart;
      expect(fresh).toMatchObject({ chatId, clientRequestId: replacement.clientRequestId, status: 'accepted' });
      if (!fresh.turnId) throw new Error('Missing replacement turn ID');
      expect(fresh.turnId).not.toBe(old.turnId);
      const newReceipt = receiptReader(client, chatId, fresh.turnId);
      expect(await newReceipt()).toMatchObject({
        state: 'pending', chatId, turnId: fresh.turnId, clientRequestId: replacement.clientRequestId,
      });
      expect(await oldReceipt()).toEqual(interrupted);

      const answer = 'Synthetic replacement answer';
      expect(newResponse.releaseText(answer)).toBe(true);
      expect(await client.waitForTurnTerminal(chatId, fresh.turnId, { afterIndex, timeoutMs }))
        .toMatchObject({ type: 'agent-run-finished', outcome: 'finished', clientRequestId: replacement.clientRequestId });
      const completed = await settledReceipt(newReceipt);
      expect(completed).toMatchObject({
        state: 'completed', chatId, turnId: fresh.turnId, clientRequestId: replacement.clientRequestId,
        output: { availability: 'available', text: answer },
      });

      const resumed = await client.runDirectChat({ chatId, agent, ...next });
      if (!resumed.turnId) throw new Error('Missing continuation turn ID');
      expect((await nextResponse.received).lastUserText).toBe(next.content);
      const nextAnswer = 'Synthetic continuation answer';
      expect(nextResponse.releaseText(nextAnswer)).toBe(true);
      expect(await client.waitForTurnTerminal(chatId, resumed.turnId, { afterIndex, timeoutMs }))
        .toMatchObject({ type: 'agent-run-finished', outcome: 'finished', clientRequestId: next.clientRequestId });
      expect(await settledReceipt(receiptReader(client, chatId, resumed.turnId))).toMatchObject({
        state: 'completed', output: { availability: 'available', text: nextAnswer },
      });
      const transcript = await client.getMessages(chatId);
      expect(transcript.transcriptViewId).toBe(newView.viewId);
      expect(userContents(transcript.messages)).toEqual([replacement.content, next.content]);
      expect(assistantContents(transcript.messages)).toEqual([answer, nextAnswer]);
      expect(client.eventsSince(afterIndex).filter(isDeletion)).toHaveLength(1);
      expect(await oldReceipt()).toEqual(interrupted);
      expect(await newReceipt()).toEqual(completed);
    } finally {
      oldResponse.releaseEcho();
      newResponse.releaseEcho();
      nextResponse.releaseEcho();
    }
  });
}, 60_000);

function inputIds(view: ReturnType<typeof readPublicationLedger>) {
  return view.rows.filter(row => row.kind === 'user-input').map(row => row.client_message_id);
}

function receiptReader(client: GarconTestClient, chatId: string, turnId: string) {
  const query = new URLSearchParams({ chatId, turnId });
  return async () => parseAgentTurnReceipt(await client.get(`/api/v1/chats/turn-receipt?${query}`));
}

async function settledReceipt(read: ReturnType<typeof receiptReader>) {
  const deadline = performance.now() + timeoutMs;
  for (;;) {
    const receipt = await read();
    if (receipt.state !== 'pending') return receipt;
    if (performance.now() >= deadline) throw new Error(`Receipt did not settle: ${receipt.turnId}`);
    await Bun.sleep(10);
  }
}

async function retryWhileOwnershipTransferPending<T>(attempt: () => Promise<T>): Promise<T> {
  const deadline = performance.now() + timeoutMs;
  for (;;) {
    try {
      return await attempt();
    } catch (error) {
      if (!isRetryableOwnershipTransferPending(error) || performance.now() >= deadline) throw error;
    }
    await Bun.sleep(10);
  }
}

function isRetryableOwnershipTransferPending(error: unknown): boolean {
  if (!(error instanceof GarconApiError) || error.status !== 409) return false;
  const body = error.body;
  return typeof body === 'object' && body !== null
    && 'errorCode' in body && body.errorCode === 'OWNERSHIP_TRANSFER_PENDING'
    && 'retryable' in body && body.retryable === true;
}
