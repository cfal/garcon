import { describe, expect, test } from 'bun:test';
import { readFile } from 'node:fs/promises';
import { join } from 'node:path';
import { admission, childResult, scriptResult } from '../../support/agent-scripts.js';
import type { AgentRunFinishedMessage, ChatMessagesMessage } from '../../../contract/ws-events.js';
import { withIntegrationFixture } from '../../support/integration-fixture.js';
import { messagesOfType } from '../../support/chat-assertions.js';
import type { HeldCompletion } from '../../support/fake-openai-server.js';
import { observeCurrentLedger } from '../../support/ledger-observations.js';
import { transcriptLedgerPath } from '../../support/transcript-ledger-probe.js';
import { COMPACTION_MODEL, CHILD_TASK, prepareDelegatedHistory, requestSnapshotChild,
  waitForParentTurnsFinished, waitForStartOutcome, startupPhases } from '../../support/delegated-start-progress.js';

describe('delegated startup progress', () => {
  test('preserves committed preparation rows across a crash without replaying startup', async () => {
    await withIntegrationFixture('delegated-start-progress-crash', async (fixture) => {
      const parent = await prepareDelegatedHistory(fixture);
      const compacting = fixture.fakeProviders.openAi.holdNext({ model: COMPACTION_MODEL });
      const { cursor, turnId } = await requestSnapshotChild(fixture, parent);
      const accepted = await waitForStartOutcome(fixture, parent, 'accepted', cursor);
      if (accepted.status !== 'accepted') throw new Error('Missing child');
      await compacting.received;
      await waitForParentTurnsFinished(fixture, parent, turnId, cursor, 1);
      const phases = await startupPhases(fixture, accepted.chatId);
      const aborted = compacting.expectAbort();
      await fixture.crashAndRestartGarcon();
      await aborted;
      expect(await startupPhases(fixture, accepted.chatId)).toEqual(phases);
      expect((await fixture.client.listChats()).sessions.find((chat) => chat.id === accepted.chatId)?.processingPhase).toBeNull();
      expect(messagesOfType((await fixture.client.getMessages(accepted.chatId)).messages, 'user-message')
        .some((message) => message.content === CHILD_TASK)).toBe(true);
      expect(messagesOfType((await fixture.client.getMessages(parent)).messages, 'transcript-notice')
        .flatMap((message) => message.detail?.type === 'script-outcome' ? [message.detail] : []))
        .toMatchObject([{ requestViewId: accepted.requestViewId, requestOrdinal: accepted.requestOrdinal, status: 'ok' }]);
    });
  }, 90_000);

  test('acknowledges before compaction, releases the parent, and replays durable milestones', async () => {
    await withIntegrationFixture('delegated-start-progress', async (fixture) => {
      const parent = await prepareDelegatedHistory(fixture);
      const compacting = fixture.fakeProviders.openAi.holdNext({ model: COMPACTION_MODEL });
      const { cursor, turnId } = await requestSnapshotChild(fixture, parent);
      const accepted = await waitForStartOutcome(fixture, parent, 'accepted', cursor);
      if (accepted.status !== 'accepted') throw new Error('Missing child');
      const child = accepted.chatId;
      await compacting.received;
      expect(await startupPhases(fixture, child)).toEqual(['preparing-context', 'compacting-context']);
      const persisted = JSON.parse(await readFile(join(fixture.dirs.workspace, 'chats.json'), 'utf8'));
      expect(persisted.sessions[child].parentChatId).toEqual(parent);
      expect(messagesOfType((await fixture.client.getMessages(child)).messages, 'user-message')
        .some((message) => message.content === CHILD_TASK)).toBe(true);

      await fixture.client.waitForEvent((event): event is AgentRunFinishedMessage => event.type === 'agent-run-finished'
        && event.chatId === parent && event.turnId !== turnId, 'parent acknowledgment turn finished', { afterIndex: cursor });
      const next = await fixture.client.runDirectChat({ chatId: parent,
        content: 'Independent parent work while the child compacts.', agent: fixture.directAgents.openAi });
      await fixture.client.waitForTurnTerminal(parent, next.turnId);
      expect((await fixture.client.listChats()).sessions.find((chat) => chat.id === child)?.processingPhase).toBe('running');
      await fixture.client.waitForStartupPreferences('beforeCompactionObserver');
      const observer = await fixture.connectObserver('during-compaction');
      expect(messagesOfType((await observer.getMessages(child)).messages, 'transcript-notice')
        .some((notice) => notice.detail?.type === 'agent-start-progress' && notice.detail.phase === 'compacting-context')).toBe(true);

      const childResponse = fixture.fakeProviders.openAi.holdNext({ matchesLastUserText: text => text.endsWith(CHILD_TASK) });
      compacting.releaseText('<summary>Synthetic retained context.</summary>');
      expect((await childResponse.received).lastUserText).toContain('Synthetic retained context.');
      childResponse.releaseText('x'.repeat(48 * 1024 + 1));
      await waitForStartOutcome(fixture, parent, 'completed', cursor);
      const callback = await fixture.fakeProviders.openAi.waitForRequest({
        matchesLastUserText: text => text.startsWith('<garcon-child-result>'),
      });
      expect(childResult(callback.lastUserText)).toMatchObject({
        ...accepted, status: 'completed', output: { availability: 'unavailable', reason: 'too-large' },
      });
      await waitForParentTurnsFinished(fixture, parent, turnId, cursor, 3);
      expect(await startupPhases(fixture, child)).toEqual(['preparing-context', 'compacting-context', 'starting-agent', 'started']);
      await fixture.restartGarcon();
      expect(await startupPhases(fixture, child)).toEqual(['preparing-context', 'compacting-context', 'starting-agent', 'started']);
    });
  }, 90_000);

  test('retains the accepted child and returns its failed turn when compaction exhausts retries', async () => {
    await withIntegrationFixture('delegated-start-compaction-failure', async (fixture) => {
      const parent = await prepareDelegatedHistory(fixture);
      const first = fixture.fakeProviders.openAi.holdNext({ model: COMPACTION_MODEL });
      const second = fixture.fakeProviders.openAi.holdNext({ model: COMPACTION_MODEL });
      const { cursor, turnId } = await requestSnapshotChild(fixture, parent);
      const accepted = await waitForStartOutcome(fixture, parent, 'accepted', cursor);
      if (accepted.status !== 'accepted') throw new Error('Missing child');
      await first.received;
      first.releaseText('Invalid synthetic summary.');
      await second.received;
      second.releaseText('Invalid synthetic summary.');
      expect(await waitForStartOutcome(fixture, parent, 'failed', cursor))
        .toMatchObject({ requestOrdinal: accepted.requestOrdinal, code: 'CARRYOVER_COMPACTION_FAILED' });
      await waitForParentTurnsFinished(fixture, parent, turnId, cursor, 2);
      expect(await startupPhases(fixture, accepted.chatId)).toEqual(['preparing-context', 'compacting-context', 'failed']);
      expect((await fixture.client.listChats()).sessions.some((chat) => chat.id === accepted.chatId)).toBe(true);
      await fixture.restartGarcon();
      expect(await startupPhases(fixture, accepted.chatId)).toEqual(['preparing-context', 'compacting-context', 'failed']);
    });
  }, 90_000);

  test('stops compaction promptly and reports interruption for the accepted child', async () => {
    await withIntegrationFixture('delegated-start-compaction-stop', async (fixture) => {
      const parent = await prepareDelegatedHistory(fixture);
      const compacting = fixture.fakeProviders.openAi.holdNext({ model: COMPACTION_MODEL });
      try {
        const { cursor, turnId } = await requestSnapshotChild(fixture, parent);
        const accepted = await waitForStartOutcome(fixture, parent, 'accepted', cursor);
        if (accepted.status !== 'accepted') throw new Error('Missing child');
        await compacting.received;
        await waitForParentTurnsFinished(fixture, parent, turnId, cursor, 1);
        const aborted = compacting.expectAbort();
        const stopCursor = fixture.client.markEvents();
        expect(await fixture.client.stopChat({ chatId: accepted.chatId, clientRequestId: crypto.randomUUID() }))
          .toMatchObject({ outcome: 'interrupt-requested' });
        await aborted;
        expect(await waitForStartOutcome(fixture, parent, 'interrupted', stopCursor))
          .toMatchObject({
            code: 'CHILD_INTERRUPTED',
            requestViewId: accepted.requestViewId, requestOrdinal: accepted.requestOrdinal,
          });
        await waitForParentTurnsFinished(fixture, parent, turnId, cursor, 2);
        expect(await startupPhases(fixture, accepted.chatId)).toEqual(['preparing-context', 'compacting-context', 'interrupted']);
        expect((await fixture.client.listChats()).sessions.find((chat) => chat.id === accepted.chatId)?.processingPhase).toBeNull();
      } finally {
        compacting.releaseEcho();
      }
    });
  }, 90_000);

  test('records child interruption while the parent acknowledgment turn is open', async () => {
    await withIntegrationFixture('delegated-start-compaction-stop-before-ack', async (fixture) => {
      const parent = await prepareDelegatedHistory(fixture);
      const compacting = fixture.fakeProviders.openAi.holdNext({ model: COMPACTION_MODEL });
      let acknowledgment: HeldCompletion | undefined;
      try {
        const { cursor, turnId, acknowledgment: heldAcknowledgment } =
          await requestSnapshotChild(fixture, parent, { holdAcknowledgment: true });
        acknowledgment = heldAcknowledgment;
        if (!acknowledgment) throw new Error('Missing the parent acknowledgment hold');
        const accepted = await waitForStartOutcome(fixture, parent, 'accepted', cursor);
        if (accepted.status !== 'accepted') throw new Error('Missing child');
        await compacting.received;
        const request = await acknowledgment.received.catch((cause: unknown) => {
          throw new Error('Did not receive the held parent acknowledgment request', { cause });
        });
        expect(accepted).toMatchObject(admission(request.lastUserText, 'startup'));

        const aborted = compacting.expectAbort();
        const stopCursor = fixture.client.markEvents();
        expect(await fixture.client.stopChat({ chatId: accepted.chatId, clientRequestId: crypto.randomUUID() }))
          .toMatchObject({ outcome: 'interrupt-requested' });
        await aborted;
        const interrupted = await waitForStartOutcome(fixture, parent, 'interrupted', stopCursor);
        expect(interrupted)
          .toMatchObject({
            code: 'CHILD_INTERRUPTED',
            requestViewId: accepted.requestViewId, requestOrdinal: accepted.requestOrdinal,
          });
        expect(fixture.client.eventsSince(cursor).filter(event =>
          (event.type === 'agent-run-finished' || event.type === 'agent-run-failed')
          && event.chatId === parent && event.turnId !== turnId), 'interruption precedes the acknowledgment terminal').toEqual([]);
        const beforeRelease = fixture.client.markEvents();
        expect(acknowledgment.releaseText(`echo:${request.lastUserText}`),
          'the parent acknowledgment response was still held at interruption').toBe(true);

        const [ackTerminal, deliveryTerminal] = await waitForParentTurnsFinished(fixture, parent, turnId, beforeRelease, 2);
        const events = fixture.client.eventsSince(beforeRelease);
        const outputs = events.flatMap((event): { ordinal: number; event: ChatMessagesMessage; result: unknown }[] => {
          if (event.type !== 'chat-messages' || event.chatId !== parent) return [];
          return event.messages.flatMap(({ ordinal, message }) => {
            if (message.type !== 'assistant-message' || !message.content.startsWith('echo:')) return [];
            const result = message.content.startsWith('echo:<garcon-script-result>')
              ? scriptResult(message.content)
              : childResult(message.content);
            return [{ ordinal, event, result }];
          });
        });
        expect(outputs.map(output => output.result)).toMatchObject([scriptResult(request.lastUserText),
          { ...accepted, status: 'interrupted', reason: 'user-stop' }]);
        expect(events.indexOf(outputs[0]!.event)).toBeLessThan(events.indexOf(ackTerminal!));
        expect(events.indexOf(ackTerminal!)).toBeLessThan(events.indexOf(outputs[1]!.event));
        expect(events.indexOf(outputs[1]!.event)).toBeLessThan(events.indexOf(deliveryTerminal!));
        expect(ackTerminal!.turnId).not.toBe(deliveryTerminal!.turnId);
        expect([ackTerminal!.outcome, deliveryTerminal!.outcome]).toEqual(['finished', 'finished']);
        const rows = observeCurrentLedger(transcriptLedgerPath(fixture.dirs.workspace, parent));
        expect(rows[0]?.viewId).toBe(accepted.requestViewId);
        expect(rows.map(row => row.ordinal)).toEqual(rows.map((_, index) => index + 1));
        expect(outputs.map(output => rows[output.ordinal]?.kind)).toEqual(['run-ended', 'run-ended']);
      } finally {
        acknowledgment?.releaseEcho();
        compacting.releaseEcho();
      }
    });
  }, 90_000);
});
