import { expect, test } from 'bun:test';
import { writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import type { ChatMessagesMessage } from '../../../contract/ws-events.js';
import { assistantContents } from '../../support/chat-assertions.js';
import { claudeText, claudeToolUse } from '../../support/fake-claude-model.js';
import { withIntegrationFixture } from '../../support/integration-fixture.js';
import { LIVE_TURN_TIMEOUT_MS } from '../../support/live-agent.js';
import { liveClaudeStartRequest } from '../../support/live-claude.js';
import { rejectionOf } from '../../support/promise-assertions.js';
import { startScriptedClaudeTestEnvironment } from '../../support/scripted-claude.js';

const proxy = fileURLToPath(new URL('../../support/reused-permission-claude-proxy.ts', import.meta.url));
const uuid = /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/i;

async function readLog(path: string): Promise<unknown[]> {
  const file = Bun.file(path);
  return await file.exists()
    ? (await file.text()).trim().split('\n').filter(Boolean).map((line): unknown => JSON.parse(line))
    : [];
}

test('[TLV5-PERM.01-CLAUDE-SCRIPTED-01] [TLV5-PERM.02-CLAUDE-SCRIPTED-01] [TLV5-PERM.04-CLAUDE-SCRIPTED-01] [TLV5-PERM.05-CLAUDE-SCRIPTED-01] [TLV5-PERM.06-CLAUDE-SCRIPTED-01] routes a delayed cancellation to only the first reused permission occurrence', async () => {
  const { model, serverEnvironment, dispose } = await startScriptedClaudeTestEnvironment();
  const firstCommand = 'touch .claude-first-permission';
  const secondCommand = 'touch .claude-second-permission';
  const reply = 'CLAUDE_REUSED_PERMISSION_COMPLETE';
  const firstToolUseId = 'toolu_cts_first';
  const secondToolUseId = 'toolu_cts_second';
  model.scriptTurn([claudeToolUse(firstToolUseId, 'Bash', { command: firstCommand })]);
  model.scriptTurn([claudeText(reply)]);

  try {
    await withIntegrationFixture('claude-scripted-reused-permissions', async (fixture) => {
      const { client, executionDirs } = fixture;
      const { root } = executionDirs;
      const chatId = fixture.newChatId();
      const afterIndex = client.markEvents();
      const turn = await client.startChat(liveClaudeStartRequest({
        chatId,
        projectPath: executionDirs.project,
        command: 'Open two synthetic approval occurrences.',
      }));
      const waitForPermission = (command: string) => client.waitForTransientPermission(
        chatId,
        ({ message }) => message.requestedTool.type === 'bash-tool-use' && message.requestedTool.command === command,
        { afterIndex, timeoutMs: LIVE_TURN_TIMEOUT_MS },
      );
      const first = await waitForPermission(firstCommand);
      const second = await waitForPermission(secondCommand);
      expect(first.permissionOccurrenceId).toMatch(uuid);
      expect(second.permissionOccurrenceId).toMatch(uuid);
      expect(first.permissionOccurrenceId).not.toBe(second.permissionOccurrenceId);

      const before = await client.getMessages(chatId);
      expect(first.transcript.transcriptViewId).toBe(before.transcriptViewId);
      expect(second.transcript.transcriptViewId).toBe(before.transcriptViewId);
      const initialRows = before.messages.flatMap(({ ordinal, message }) => message.type === 'permission-request'
        ? [{ ordinal, permissionOccurrenceId: message.permissionOccurrenceId }] : []);
      expect(initialRows.map(({ permissionOccurrenceId }) => permissionOccurrenceId))
        .toEqual([first.permissionOccurrenceId, second.permissionOccurrenceId]);
      const initialOrdinals = initialRows.map(({ ordinal }) => ordinal);
      expect(new Set(initialOrdinals).size).toBe(2);

      await Bun.write(join(root, 'permission-cancel-release'), 'release first cancellation');
      const cancellation = await client.waitForEvent(
        (event): event is ChatMessagesMessage => event.type === 'chat-messages'
          && event.chatId === chatId
          && event.messages.some(({ message }) => message.type === 'permission-cancelled'),
        'the provider cancellation of the first reused occurrence',
        { afterIndex, timeoutMs: LIVE_TURN_TIMEOUT_MS },
      );
      expect(cancellation.transcriptViewId).toBe(before.transcriptViewId);
      expect(cancellation.messages.flatMap(({ message }) => message.type === 'permission-cancelled'
        ? [message.permissionOccurrenceId] : [])).toEqual([first.permissionOccurrenceId]);
      const snapshot = await client.getChatSnapshot(chatId, 0);
      expect(snapshot.transientFeed.rows.map((row) => row.permissionOccurrenceId)).toEqual([second.permissionOccurrenceId]);

      const decide = ({ permissionOccurrenceId, runId }: typeof first) => client.sendPermissionDecision({
        clientRequestId: crypto.randomUUID(),
        chatId,
        permissionOccurrenceId,
        allow: true,
        alwaysAllow: false,
        control: { chatId, permissionOccurrenceId, runId, serverInstanceId: snapshot.transientFeed.serverInstanceId },
      });
      expect(await rejectionOf(decide(first))).toMatchObject({
        status: 409,
        body: { errorCode: 'PERMISSION_NOT_ACTIONABLE', retryable: false },
      });
      expect(await readLog(join(root, 'permission-callbacks.jsonl'))).toEqual([]);
      expect(await decide(second)).toMatchObject({ status: 'accepted' });
      expect((await client.waitForTurnTerminal(chatId, turn.turnId, { afterIndex, timeoutMs: LIVE_TURN_TIMEOUT_MS })).type)
        .toBe('agent-run-finished');

      const complete = await client.getMessages(chatId);
      expect(complete.transcriptViewId).toBe(before.transcriptViewId);
      expect(complete.messages.flatMap(({ ordinal, message }) => {
        switch (message.type) {
          case 'permission-request':
          case 'permission-cancelled':
          case 'permission-expired':
          case 'permission-resolved':
            return [[ordinal, message.type, message.permissionOccurrenceId]];
          default:
            return [];
        }
      })).toEqual([
        [initialOrdinals[0], 'permission-request', first.permissionOccurrenceId],
        [initialOrdinals[1], 'permission-request', second.permissionOccurrenceId],
        [cancellation.messages.find(({ message }) => message.type === 'permission-cancelled')?.ordinal,
          'permission-cancelled', first.permissionOccurrenceId],
        [expect.any(Number), 'permission-resolved', second.permissionOccurrenceId],
      ]);
      expect(assistantContents(complete.messages)).toEqual([reply]);

      const requests = await readLog(join(root, 'permission-requests.jsonl'));
      const requestId = (requests[0] as { requestId?: unknown } | undefined)?.requestId;
      expect(requestId).toEqual(expect.any(String));
      expect(requests).toEqual([
        { occurrence: 'first', requestId, command: firstCommand, toolUseId: firstToolUseId },
        { occurrence: 'second', requestId, command: secondCommand, toolUseId: secondToolUseId },
        { occurrence: 'first', requestId, terminal: 'cancelled' },
      ]);
      expect(await readLog(join(root, 'permission-callbacks.jsonl'))).toEqual([
        { requestId, subtype: 'success', response: { behavior: 'allow', updatedInput: { command: secondCommand } } },
      ]);
      expect(await Bun.file(join(executionDirs.project, '.claude-first-permission')).exists()).toBe(false);
      expect(await Bun.file(join(executionDirs.project, '.claude-second-permission')).exists()).toBe(true);
      model.assertSettled();
    }, {
      serverEnvironment,
      resolveServerEnvironment({ root }) {
        return {
          CLAUDE_BINARY: join(root, 'claude-permission-proxy'),
          GARCON_REUSED_PERMISSION_CLAUDE_BINARY: serverEnvironment.CLAUDE_BINARY!,
          GARCON_REUSED_PERMISSION_CALLBACK_LOG: join(root, 'permission-callbacks.jsonl'),
          GARCON_REUSED_PERMISSION_CANCEL_RELEASE: join(root, 'permission-cancel-release'),
          GARCON_REUSED_PERMISSION_REQUEST_LOG: join(root, 'permission-requests.jsonl'),
          GARCON_REUSED_PERMISSION_SECOND_COMMAND: secondCommand,
          GARCON_REUSED_PERMISSION_SECOND_TOOL_USE_ID: secondToolUseId,
        };
      },
      async prepareWorkspace({ root }) {
        await writeFile(join(root, 'claude-permission-proxy'),
          `#!/usr/bin/env bash\nexec ${JSON.stringify(process.execPath)} ${JSON.stringify(proxy)} "$@"\n`,
          { mode: 0o700 });
      },
    });
  } finally {
    dispose();
  }
}, 60_000);

test.each(['allow', 'deny', 'stop'] as const)(
  '[TLV5-PERM.02-CLAUDE-SCRIPTED-02] preserves the requested Claude permission occurrence through %s',
  async (action) => {
    const { model, serverEnvironment, dispose } = await startScriptedClaudeTestEnvironment();
    const output = '.claude-occurrence-tool-ran';
    const toolId = 'toolu_cts_exact_terminal';
    model.scriptTurn([claudeToolUse(toolId, 'Bash', { command: `touch ${output}` })]);
    if (action !== 'stop') model.scriptTurn([claudeText('Synthetic permission disposition understood.')]);

    try {
      await withIntegrationFixture('claude-scripted-occurrence-terminal', async (fixture) => {
        const { client, executionDirs } = fixture;
        const chatId = fixture.newChatId();
        const afterIndex = client.markEvents();
        const turn = await client.startChat(liveClaudeStartRequest({
          chatId, projectPath: executionDirs.project, command: 'Run the synthetic tool if authorized.',
        }));
        const permission = await client.waitForTransientPermission(
          chatId, ({ message }) => message.requestedTool.type === 'bash-tool-use' && message.requestedTool.toolId === toolId,
          { afterIndex, timeoutMs: LIVE_TURN_TIMEOUT_MS },
        );
        const { permissionOccurrenceId } = permission;
        const before = await client.getMessages(chatId);
        const requested = before.messages.filter(({ message }) => message.type === 'permission-request');
        expect(requested).toEqual([expect.objectContaining({ message: expect.objectContaining({ permissionOccurrenceId }) })]);

        if (action === 'stop') {
          const stop = await client.stopChat({ chatId, clientRequestId: crypto.randomUUID() });
          expect(stop.outcome).toBe('interrupt-requested');
        } else {
          const decision = await client.sendPermissionDecision({
            chatId, clientRequestId: crypto.randomUUID(), permissionOccurrenceId,
            allow: action === 'allow', alwaysAllow: false,
          });
          expect(decision.status).toBe('accepted');
        }

        const terminalType = action === 'stop' ? 'permission-cancelled' : 'permission-resolved';
        const terminal = await client.waitForEvent(
          (event): event is ChatMessagesMessage => event.type === 'chat-messages'
            && event.chatId === chatId && event.messages.some(({ message }) => message.type === terminalType),
          `${terminalType} from the real CLI turn`, { afterIndex, timeoutMs: LIVE_TURN_TIMEOUT_MS },
        );
        expect(terminal.transcriptViewId).toBe(before.transcriptViewId);
        const lifecycle = terminal.messages.filter(({ message }) => message.type === terminalType);
        expect(lifecycle).toEqual([expect.objectContaining({ message: expect.objectContaining({
          type: terminalType, permissionOccurrenceId,
          ...(action === 'stop' ? {} : { allowed: action === 'allow' }),
        }) })]);
        expect(lifecycle[0]!.ordinal).toBeGreaterThan(requested[0]!.ordinal);

        expect((await client.waitForTurnTerminal(chatId, turn.turnId, { afterIndex, timeoutMs: LIVE_TURN_TIMEOUT_MS })).type)
          .toBe('agent-run-finished');
        if (action === 'stop' && process.env.GARCON_TEST_TRACE_DIR) {
          // The interrupted tool result can arrive after the cancellation row and run end.
          await client.waitForEvent(
            (event): event is ChatMessagesMessage => event.type === 'chat-messages'
              && event.chatId === chatId && event.transcriptViewId === before.transcriptViewId
              && event.messages.some(({ message }) => message.type === 'tool-result' && message.toolId === toolId),
            'the interrupted tool result', { afterIndex, timeoutMs: 10_000 },
          );
          await client.ping();
        }
        const page = await client.getMessages(chatId);
        expect(page.transcriptViewId).toBe(before.transcriptViewId);
        expect(page.messages.filter(({ message }) => message.type === 'permission-resolved'
          || message.type === 'permission-cancelled' || message.type === 'permission-expired')).toEqual(lifecycle);
        expect((await client.getChatSnapshot(chatId, 0)).transientFeed.rows).toEqual([]);
        expect(await Bun.file(join(executionDirs.project, output)).exists()).toBe(action === 'allow');
        model.assertSettled();
      }, { serverEnvironment });
    } finally {
      dispose();
    }
  },
  60_000,
);
