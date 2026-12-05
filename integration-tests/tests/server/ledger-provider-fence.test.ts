import { expect, test } from 'bun:test';
import { Database } from 'bun:sqlite';
import { join } from 'node:path';
import { parseAgentTurnReceipt } from '../../../contract/agent-turn-receipt.js';
import type { ChatTransientFeedMutationMessage } from '../../../contract/ws-events.js';
import { withTimeout } from '../../support/deferred.js';
import { claudeToolUse } from '../../support/fake-claude-model.js';
import { withIntegrationFixture } from '../../support/integration-fixture.js';
import { readPublicationLedger } from '../../support/ledger-publication-witness.js';
import { createLiveClaudeProtocolProbe } from '../../support/live-claude-protocol-probe.js';
import { liveClaudeStartRequest } from '../../support/live-claude.js';
import { rejectionOf } from '../../support/promise-assertions.js';
import { startScriptedClaudeTestEnvironment } from '../../support/scripted-claude.js';

// Claude waits for an outstanding Bash decision before returning the tool
// result. The serving regression covers a provider row with a pending
// permission; these stock-process cases exercise the two witnesses separately.
test.each([
  ['abandons a live Claude turn when storage fences its provider tool row', 'provider'] as const,
  ['cancels the live Claude turn and removes its outstanding permission once', 'permission'] as const,
])('%s', async (_title, target) => {
  const { model, serverEnvironment, dispose } = await startScriptedClaudeTestEnvironment();
  const probe = createLiveClaudeProtocolProbe(serverEnvironment);
  const toolId = 'toolu_fenced_tool';
  const neverRun = '.fenced-tool-must-not-run';
  const input = 'Ask before running the synthetic tool.';
  const modelTurn = model.scriptHeldTurn([claudeToolUse(toolId, 'Bash', { command: `touch ${neverRun}` })]);
  try {
    await withIntegrationFixture(`ledger-provider-fence-${target}`, async (fixture) => {
      const { client, dirs } = fixture;
      const chatId = fixture.newChatId();
      const cursor = client.markEvents();
      const request = liveClaudeStartRequest({ chatId, projectPath: fixture.executionDirs.project,
        command: input, permissionMode: 'default' });
      const turn = await client.startChat(request);
      const operation = await probe.waitForInputStarted();
      const call = await withTimeout(modelTurn.requested, 15_000, () => 'Claude did not reach its held model request');
      expect(call.lastUserText).toContain(input);
      await client.waitForProcessing(chatId, true, { afterIndex: cursor });
      const permission = target === 'permission' ? await (async () => {
        modelTurn.release();
        return client.waitForTransientPermission(chatId, ({ message }) =>
          message.type === 'permission-request' && message.requestedTool.toolId === toolId, { afterIndex: cursor });
      })() : undefined;
      const snapshot = await client.getChatSnapshot(chatId, 0);
      expect(snapshot.transientFeed.rows.map(row => row.permissionOccurrenceId))
        .toEqual(permission ? [permission.permissionOccurrenceId] : []);

      const ledger = () => readPublicationLedger(dirs.workspace, chatId);
      const before = ledger();
      // The original does not abandon a provider when an unrelated notice
      // write fails. Use Stop there to compare permission retirement, not the
      // native owner's response to that notice fault.
      const referenceStop = target === 'permission' && process.env.GARCON_TEST_CONTROLLER !== 'rust';
      const db = referenceStop ? undefined
        : new Database(join(dirs.workspace, 'transcript-ledgers', chatId, 'ledger.sqlite'), { readwrite: true });
      const fault = target === 'provider'
        ? "NEW.kind = 'provider-row' AND json_extract(NEW.payload_json, '$.value.type') = 'bash-tool-use'"
          + ` AND json_extract(NEW.payload_json, '$.value.toolId') = '${toolId}'`
        : "NEW.kind = 'notice' AND NEW.client_message_id = 'fenced-live-notice'";
      try {
        db?.exec(`CREATE TRIGGER fail_live_turn_write BEFORE INSERT ON transcript_rows
          WHEN ${fault} BEGIN SELECT RAISE(ABORT, 'synthetic live turn write failure'); END`);
        const boundary = client.markEvents();
        if (target === 'provider') {
          modelTurn.release();
        } else if (referenceStop) {
          expect(await client.stopChat({ chatId, clientRequestId: 'stop-pending-permission' }))
            .toMatchObject({ chatId, outcome: 'interrupt-requested' });
        } else {
          expect(await rejectionOf(client.post('/api/v1/chats/rows', {
            chatId, transcriptViewId: before.viewId, clientMessageId: 'fenced-live-notice',
            clientRequestId: 'fenced-live-notice', content: 'Synthetic fenced notice',
            presentation: { style: 'notice' }, format: 'plain', disclosure: 'expanded',
          }))).toMatchObject({ body: { errorCode: 'TRANSCRIPT_UNAVAILABLE' } });
        }

        const terminal = await client.waitForTurnTerminal(chatId, turn.turnId, { afterIndex: boundary, timeoutMs: 12_000 });
        expect(terminal.clientRequestId).toBe(request.clientRequestId);
        expect(terminal.type).toBe(referenceStop ? 'agent-run-finished' : 'agent-run-failed');
        if (terminal.type === 'agent-run-finished') {
          expect(terminal.outcome).toBe('interrupted');
        } else {
          expect(terminal.error).toContain('Transcript storage failed');
        }
        expect(await probe.waitForTerminal()).toMatchObject({ userMessageUuid: operation });
        const isRemoval = (event: { type: string }): event is ChatTransientFeedMutationMessage => {
          if (event.type !== 'chat-transient-feed-mutation' || !permission) return false;
          const { chatId: origin, mutation } = event as ChatTransientFeedMutationMessage;
          return origin === chatId && (
            (mutation.kind === 'remove' && mutation.permissionOccurrenceId === permission.permissionOccurrenceId)
            || (referenceStop && mutation.kind === 'clear-run' && mutation.runId === permission.runId)
          );
        };
        if (permission) await client.waitForEvent(isRemoval, 'fenced run permission removal', { afterIndex: boundary });
        const receipt = parseAgentTurnReceipt(await client.get(
          `/api/v1/chats/turn-receipt?${new URLSearchParams({ chatId, turnId: turn.turnId })}`,
        ));
        expect(receipt).toMatchObject({ chatId, turnId: turn.turnId, clientRequestId: request.clientRequestId,
          output: { availability: 'unavailable', reason: 'no-final-response' },
          ...(referenceStop ? { state: 'interrupted', reason: 'user-stop' }
            : { state: 'failed', errorCode: 'TRANSCRIPT_UNAVAILABLE' }) });
        if (!referenceStop) expect(ledger()).toEqual(before);
        expect((await client.getChatSnapshot(chatId, 0)).transientFeed.rows).toEqual([]);
        expect(await Bun.file(join(fixture.executionDirs.project, neverRun)).exists()).toBe(false);
        expect((await client.reconnectState([chatId])).processing).toEqual({ outcome: 'snapshot', chats: [] });
        expect((await client.getExecutionControl(chatId)).queue.entries).toEqual([]);

        const peer = fixture.newChatId();
        const healthy = await client.startDirectChat({
          chatId: peer, agent: fixture.directAgents.openAi, projectPath: fixture.executionDirs.project,
          content: 'Synthetic healthy peer after the fence.',
        });
        expect(await client.waitForTurnTerminal(peer, healthy.turnId)).toMatchObject({ type: 'agent-run-finished', outcome: 'finished' });
        const events = client.eventsSince(boundary);
        expect(events.filter(isRemoval)).toHaveLength(permission ? 1 : 0);
        const terminals = events.filter(event => (event.type === 'agent-run-finished' || event.type === 'agent-run-failed')
          && event.chatId === chatId && event.turnId === turn.turnId);
        expect(terminals).toHaveLength(1);
        model.assertSettled();
      } finally {
        db?.exec('DROP TRIGGER IF EXISTS fail_live_turn_write');
        db?.close();
      }
    }, { serverEnvironment, prepareWorkspace: probe.prepareWorkspace });
  } finally {
    modelTurn.release();
    dispose();
  }
}, 90_000);
