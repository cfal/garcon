import { setExecutorScriptRules } from '../../support/garcon-script.js';
import { expect, test } from 'bun:test';
import { parseAgentTurnReceipt } from '../../../contract/agent-turn-receipt.js';
import type { AddChatRowResponse } from '../../../contract/chat-row-contracts.js';
import { garconCommandResultContent } from '../../../contract/garcon-command-results.js';
import type { AgentRunFinishedMessage, ChatMessagesMessage } from '../../../contract/ws-events.js';
import type { HeldResponsesRequest } from '../../support/fake-openai-responses-server.js';
import type { GarconTestClient } from '../../support/garcon-client.js';
import { withIntegrationFixture } from '../../support/integration-fixture.js';
import { assertInterruptedChildEdge, assertSocketLedger, childOutcomes, readPublicationLedger, type PublicationWrite } from '../../support/ledger-publication-witness.js';

const wait = { timeoutMs: 15_000 };

test('both browsers receive each committed chat prefix before its terminal effects', async () => {
  await withIntegrationFixture('ledger-publication', async (fixture) => {
    const { client, dirs, directAgents: { openAiResponses: agent }, fakeProviders: { openAiResponses: model } } = fixture;
    const observer = await fixture.connectObserver('ledger-witness');
    const browsers = [client, observer];
    const answer = 'Synthetic committed answer';
    const chats: {
      chatId: string; outcome: 'finished' | 'interrupted'; baseline: ReturnType<typeof readPublicationLedger>;
      content: string; held: HeldResponsesRequest; clientRequestId: string; clientMessageId: string;
    }[] = [];
    try {
      for (const outcome of ['finished', 'interrupted'] as const) {
        const chatId = fixture.newChatId();
        const seeded = await client.startDirectChat({ chatId, agent, projectPath: dirs.project, content: `Seed ${outcome}` });
        await Promise.all(browsers.map(browser => browser.waitForTurnTerminal(chatId, seeded.turnId, wait)));
        const baseline = readPublicationLedger(dirs.workspace, chatId);
        for (const browser of browsers) {
          const subscription = await browser.subscribe(chatId, baseline.viewId, baseline.lastOrdinal);
          expect(subscription).toMatchObject({ chatId, transcriptViewId: baseline.viewId, throughOrdinal: baseline.lastOrdinal, messages: [] });
        }
        const content = `Synthetic ${outcome} input`;
        chats.push({ chatId, outcome, baseline, content, held: model.holdNext({ lastUserText: content }),
          clientRequestId: `${outcome}-request`, clientMessageId: `${outcome}-input` });
      }
      const cursors = browsers.map(browser => browser.markEvents());
      const turns = await Promise.all(chats.map(async ({ chatId, content, outcome, clientRequestId, clientMessageId, held }) => {
        const accepted = await client.runDirectChat({ chatId, agent, content, clientRequestId, clientMessageId });
        expect(accepted).toMatchObject({ chatId, clientRequestId, status: 'accepted' });
        if (!accepted.turnId) throw new Error(`No accepted turn for ${chatId}`);
        expect((await held.received).lastUserText).toBe(content);
        return { turnId: accepted.turnId, outcome, clientRequestId, clientMessageId, content,
          answer: outcome === 'finished' ? answer : undefined };
      }));
      const [finished, interrupted] = chats;
      expect(finished.held.releaseText(answer)).toBe(true);
      const [, stop] = await Promise.all([
        interrupted.held.expectAbort(),
        client.stopChat({ chatId: interrupted.chatId, clientRequestId: 'witness-stop' }),
      ]);
      expect(stop).toMatchObject({ clientRequestId: 'witness-stop', chatId: interrupted.chatId, outcome: 'interrupt-requested' });

      const observations = await Promise.all(chats.map(async ({ chatId, baseline }, index) => {
        const turn = turns[index];
        const terminal = await client.waitForTurnTerminal(chatId, turn.turnId, { ...wait, afterIndex: cursors[0] });
        expect(terminal).toMatchObject({ type: 'agent-run-finished', outcome: turn.outcome });
        const tailId = `${turn.outcome}-tail`;
        const sentinelId = `${turn.outcome}-sentinel`;
        const tail = await appendRow(client, chatId, baseline.viewId, tailId);
        const sentinel = await appendRow(client, chatId, baseline.viewId, sentinelId);
        await Promise.all(browsers.map((browser, socket) => waitForSentinel(browser, sentinel, cursors[socket])));
        const committed = readPublicationLedger(dirs.workspace, chatId);
        return { chatId, baseline, committed, turn, tail, sentinel };
      }));
      for (const [socket, browser] of browsers.entries()) {
        const events = browser.eventsSince(cursors[socket]);
        for (const observation of observations) {
          assertSocketLedger({ ...observation, events, socket: socket === 0 ? 'origin' : 'observer' });
        }
      }
    } finally {
      for (const { held } of chats) held.releaseEcho();
    }
  });
}, 60_000);

async function appendRow(client: GarconTestClient, chatId: string, transcriptViewId: string, id: string): Promise<PublicationWrite> {
  const request = {
    chatId, transcriptViewId, clientMessageId: id, clientRequestId: id,
    content: id, presentation: { style: 'notice' }, format: 'plain', disclosure: 'expanded',
  } satisfies PublicationWrite['request'];
  const receipt = await client.post<AddChatRowResponse>('/api/v1/chats/rows', request);
  return { request, receipt };
}

function waitForSentinel(browser: GarconTestClient, { request, receipt }: PublicationWrite, afterIndex: number) {
  return browser.waitForEvent((event): event is ChatMessagesMessage =>
    event.type === 'chat-messages' && event.chatId === request.chatId
    && event.transcriptViewId === request.transcriptViewId
    && event.messages.some(({ message }) => message.type === 'cli-row' && message.content === request.content),
  `ordered ledger sentinel ${request.clientMessageId} (receipt ordinal ${receipt.ordinal})`, { ...wait, afterIndex });
}

test('an interrupted child terminal precedes its linked parent result and follow-up child idle on both browsers', async () => {
  await withIntegrationFixture('ledger-publication-delegated', async (fixture) => {
    await setExecutorScriptRules(fixture, { start_chat: 'allow', change_target: 'allow' });
    const { client, dirs, directAgents: { openAiResponses: agent }, fakeProviders: { openAiResponses: model } } = fixture;
    const browsers = [client, await fixture.connectObserver('delegation-witness')];
    const parent = fixture.newChatId();
    const prompt = 'Delegate a synthetic ordering task.';
    const childPrompt = 'Hold this synthetic child task.';
    const ref = 'publication-edge';
    const initial = model.holdNext({ lastUserText: prompt });
    const child = model.holdNext({ lastUserText: childPrompt });
    const acknowledgment = model.holdNext({ lastUserTextIncludes: 'status="accepted"' });
    const followup = model.holdNext({ lastUserTextIncludes: 'status="interrupted"' });
    try {
      const cursors = browsers.map(browser => browser.markEvents());
      await client.startDirectChat({ chatId: parent, agent, projectPath: dirs.project, content: prompt });
      await initial.received;
      expect(initial.releaseText(`<garcon-start-agent ref="${ref}" agent="${agent.agentId}" provider="${agent.provider.providerId}" model="${agent.provider.model}">${childPrompt}</garcon-start-agent>`)).toBe(true);
      const outcome = (event: ChatMessagesMessage, status: string) => event.chatId === parent
        && childOutcomes(event).find(detail => detail.ref === ref && detail.status === status);
      const admission = await client.waitForEvent((event): event is ChatMessagesMessage =>
        event.type === 'chat-messages' && !!outcome(event, 'accepted'), 'linked child admission', { ...wait, afterIndex: cursors[0] });
      const admitted = outcome(admission, 'accepted');
      if (!admitted || admitted.status !== 'accepted') throw new Error('Missing accepted child identity');
      const childId = admitted.chatId;
      await child.received;
      expect((await acknowledgment.received).lastUserText).toBe(garconCommandResultContent(admitted));
      expect(acknowledgment.releaseText('Synthetic child admission observed.')).toBe(true);
      await client.waitForEventCount((event): event is AgentRunFinishedMessage =>
        event.type === 'agent-run-finished' && event.chatId === parent, 2,
      'parent delegation and acknowledgment turns finished', { ...wait, afterIndex: cursors[0] });

      const parentLedger = readPublicationLedger(dirs.workspace, parent);
      const childLedger = readPublicationLedger(dirs.workspace, childId);
      expect(admitted.requestViewId).toBe(parentLedger.viewId);
      const request = parentLedger.rows.find(row => row.ordinal === admitted.requestOrdinal);
      expect(request?.kind).toBe('notice');
      if (!request) throw new Error('Missing SQLite delegation source');
      expect(JSON.parse(request.payload_json).value.detail).toMatchObject({ type: 'agent-start-request', command: { ref } });
      for (const [socket, browser] of browsers.entries()) {
        await browser.subscribe(parent, parentLedger.viewId, parentLedger.lastOrdinal);
        await browser.subscribe(childId, childLedger.viewId, childLedger.lastOrdinal);
        const events = browser.eventsSince(cursors[socket]);
        expect(events.some(event => event.type === 'agent-run-finished' && event.chatId === childId)).toBe(false);
        expect(events.some(event => event.type === 'chat-messages' && outcome(event, 'interrupted'))).toBe(false);
      }
      const abort = child.expectAbort();
      const stopCursors = browsers.map(browser => browser.markEvents());
      const stopped = client.stopChat({ chatId: childId, clientRequestId: 'stop-ordering-child' });
      const [, stop] = await Promise.all([abort, stopped]);
      expect(stop).toMatchObject({ chatId: childId, clientRequestId: 'stop-ordering-child', outcome: 'interrupt-requested' });
      const terminal = await client.waitForTurnTerminal(childId, undefined, { ...wait, afterIndex: stopCursors[0] });
      expect(terminal).toMatchObject({ type: 'agent-run-finished', outcome: 'interrupted' });
      if (!terminal.turnId || !terminal.clientRequestId) throw new Error('Missing accepted child turn identity');
      const persisted = readPublicationLedger(dirs.workspace, childId);
      const ends = persisted.rows.filter(row => row.ordinal > childLedger.lastOrdinal && row.kind === 'run-ended');
      expect(ends).toHaveLength(1);
      expect(JSON.parse(ends[0].payload_json).value.outcome).toBe('interrupted');
      const endOrdinal = ends[0].ordinal;

      for (const [socket, browser] of browsers.entries()) {
        const afterIndex = stopCursors[socket];
        const finished = await browser.waitForTurnTerminal(childId, terminal.turnId, { ...wait, afterIndex });
        await browser.waitForEvent((event): event is ChatMessagesMessage =>
          event.type === 'chat-messages' && !!outcome(event, 'interrupted'), 'linked child interruption on parent', { ...wait, afterIndex });
        const terminalIndex = browser.events().indexOf(finished);
        await browser.waitForProcessing(childId, false, { ...wait, afterIndex: terminalIndex + 1 });
        const completion = assertInterruptedChildEdge({ socket: `socket ${socket + 1}`, events: browser.eventsSince(afterIndex),
          parent, admission: admitted, childView: childLedger.viewId, endOrdinal, turnId: terminal.turnId, clientRequestId: terminal.clientRequestId });
        expect((await followup.received).lastUserText).toBe(garconCommandResultContent(completion));
      }
      const receipt = parseAgentTurnReceipt(await client.get(
        `/api/v1/chats/turn-receipt?${new URLSearchParams({ chatId: childId, turnId: terminal.turnId })}`,
      ));
      expect(receipt).toMatchObject({ chatId: childId, turnId: terminal.turnId,
        clientRequestId: terminal.clientRequestId, state: 'interrupted', reason: 'user-stop' });
      expect(followup.releaseText('Synthetic child interruption observed.')).toBe(true);
      await Promise.all(browsers.map((browser, index) => browser.waitForEvent((event): event is ChatMessagesMessage =>
        event.type === 'chat-messages' && event.chatId === parent && event.messages.some(({ message }) =>
          message.type === 'assistant-message' && message.content === 'Synthetic child interruption observed.'),
      'parent consumed linked child result', { ...wait, afterIndex: cursors[index] })));
    } finally {
      for (const held of [initial, child, acknowledgment, followup]) held.releaseEcho();
    }
  });
}, 60_000);
