import { expect, test } from 'bun:test';
import { join } from 'node:path';
import type { ChatMessage } from '../../../contract/chat-types.js';
import type { ChatMessagesMessage } from '../../../contract/ws-events.js';
import { assistantContents, userContents } from '../../support/chat-assertions.js';
import { claudeText, claudeToolUse, type FakeClaudeModel } from '../../support/fake-claude-model.js';
import type { GarconTestClient } from '../../support/garcon-client.js';
import { withIntegrationFixture, type IntegrationFixture } from '../../support/integration-fixture.js';
import { LIVE_TURN_TIMEOUT_MS, reloadUntilNativeContains, waitForVisibleResponse } from '../../support/live-agent.js';
import { liveClaudeRunRequest, liveClaudeStartRequest } from '../../support/live-claude.js';
import { waitForPersistedNativeSession } from '../../support/persisted-chat.js';
import { startScriptedClaudeTestEnvironment } from '../../support/scripted-claude.js';

async function withClaude(
  run: (fixture: IntegrationFixture, model: FakeClaudeModel) => Promise<void>,
): Promise<void> {
  const { model, serverEnvironment, dispose } = await startScriptedClaudeTestEnvironment();
  try {
    await withIntegrationFixture('claude-scripted-publisher-routing', async (fixture) => {
      await run(fixture, model);
      model.assertSettled();
    }, { serverEnvironment });
  } finally {
    dispose();
  }
}

async function withHeldPeer(
  fixture: IntegrationFixture,
  model: FakeClaudeModel,
  run: () => Promise<void>,
): Promise<void> {
  const { client, executionDirs } = fixture;
  const peer = fixture.newChatId();
  const prompt = 'Hold this synthetic Claude peer.';
  const reply = 'Synthetic peer reply after release.';
  const held = model.scriptHeldTurn([claudeText(reply)]);
  const cursor = client.markEvents();
  try {
    const turn = await client.startChat(liveClaudeStartRequest({
      chatId: peer, command: prompt, projectPath: executionDirs.project, permissionMode: 'bypassPermissions',
    }));
    expect((await held.requested).lastUserText).toContain(prompt);
    const before = await client.getMessages(peer);
    expect(userContents(before.messages)).toEqual([prompt]);
    expect(assistantContents(before.messages)).toEqual([]);
    const heldCursor = client.markEvents();

    await run();

    expect((await client.ping()).processing).toEqual({
      outcome: 'snapshot', chats: [{ chatId: peer, phase: 'running' }],
    });
    expect(await client.getMessages(peer)).toEqual(before);
    expect(client.eventsSince(heldCursor).filter((event) => (
      (event.type === 'chat-messages' && event.messages.length > 0)
      || event.type === 'agent-run-finished' || event.type === 'agent-run-failed'
    ) && event.chatId === peer)).toEqual([]);

    held.release();
    await waitForVisibleResponse({ fixture, chatId: peer, turnId: turn.turnId, marker: reply, afterIndex: cursor });
    const after = await client.getMessages(peer);
    expect(after.transcriptViewId).toBe(before.transcriptViewId);
    expect(after.messages.slice(0, before.messages.length)).toEqual(before.messages);
    expect(assistantContents(after.messages)).toEqual([reply]);
    expectPublishedRow(client, after, cursor, (message) => message.type === 'assistant-message' && message.content === reply);
  } finally {
    held.release();
  }
}

function expectPublishedRow(
  client: GarconTestClient,
  page: Awaited<ReturnType<GarconTestClient['getMessages']>>,
  cursor: number,
  matches: (message: ChatMessage) => boolean,
) {
  const rows = page.messages.filter(({ message }) => matches(message));
  expect(rows).toHaveLength(1);
  const broadcasts = client.eventsSince(cursor).flatMap((event) => event.type === 'chat-messages'
    ? event.messages.filter(({ message }) => matches(message)).map((row) => ({
      chatId: event.chatId, viewId: event.transcriptViewId, row,
    }))
    : []);
  const [row] = rows;
  expect(broadcasts).toEqual([{ chatId: page.chatId, viewId: page.transcriptViewId, row }]);
  return row!;
}

test('[TLV5-L07.09-CLAUDE-SCRIPTED-01] publishes Resume only to its replacement view while a Claude peer is held', async () => {
  await withClaude(async (fixture, model) => {
    const { client, dirs, executionDirs } = fixture;
    const chatId = fixture.newChatId();
    const firstReply = 'Synthetic Claude reply before Reload.';
    const resumeReply = 'Synthetic Claude reply from the resumed operation.';
    model.scriptTurn([claudeText(firstReply)]);
    const firstCursor = client.markEvents();
    const first = await client.startChat(liveClaudeStartRequest({
      chatId, command: 'Seed the owning Claude session.', projectPath: executionDirs.project,
      permissionMode: 'bypassPermissions',
    }));
    await waitForVisibleResponse({ fixture, chatId, turnId: first.turnId, marker: firstReply, afterIndex: firstCursor });
    const original = await client.getMessages(chatId);
    const native = await waitForPersistedNativeSession({ directories: dirs, chatId, agentId: 'claude' });
    await reloadUntilNativeContains(fixture, chatId, firstReply);
    const reloaded = await client.getMessages(chatId);
    expect(reloaded.transcriptViewId).not.toBe(original.transcriptViewId);

    const cursor = client.markEvents();
    const owner = model.scriptHeldTurn([claudeText(resumeReply)]);
    try {
      const request = liveClaudeRunRequest({ chatId, command: 'Resume the owning Claude session.', permissionMode: 'bypassPermissions' });
      const resumed = await client.runChat(request);
      expect((await owner.requested).lastUserText).toContain(request.command);
      await withHeldPeer(fixture, model, async () => {
        owner.release();
        await waitForVisibleResponse({ fixture, chatId, turnId: resumed.turnId, marker: resumeReply, afterIndex: cursor });
        const after = await client.getMessages(chatId);
        expect(after.transcriptViewId).toBe(reloaded.transcriptViewId);
        expect(after.messages.slice(0, reloaded.messages.length)).toEqual(reloaded.messages);
        const input = expectPublishedRow(client, after, cursor, (message) => message.type === 'user-message'
          && message.metadata?.clientMessageId === request.clientMessageId);
        const reply = expectPublishedRow(client, after, cursor, (message) => message.type === 'assistant-message'
          && message.content === resumeReply);
        expect(reply.ordinal).toBeGreaterThan(input.ordinal);
        const binding = await waitForPersistedNativeSession({ directories: dirs, chatId, agentId: 'claude' });
        expect(binding.agentSessionId).toBe(native.agentSessionId);
      });
    } finally {
      owner.release();
    }
  });
}, 90_000);

test.each(['approval', 'cancellation'] as const)(
  '[TLV5-L07.09-CLAUDE-SCRIPTED-02] publishes permission %s only to its owning turn while a Claude peer is held',
  async (action) => {
    await withClaude(async (fixture, model) => {
      const { client, executionDirs } = fixture;
      const chatId = fixture.newChatId();
      const file = '.claude-publisher-tool-ran';
      const toolId = 'toolu_publisher_routing';
      const cursor = client.markEvents();
      model.scriptTurn([claudeToolUse(toolId, 'Bash', { command: `touch ${file}` })]);
      const turn = await client.startChat(liveClaudeStartRequest({
        chatId, command: 'Request approval for a synthetic tool.', projectPath: executionDirs.project,
      }));
      const permission = await client.waitForTransientPermission(chatId,
        ({ message }) => message.requestedTool.type === 'bash-tool-use' && message.requestedTool.toolId === toolId,
        { afterIndex: cursor, timeoutMs: LIVE_TURN_TIMEOUT_MS },
      );
      const { permissionOccurrenceId } = permission;
      await withHeldPeer(fixture, model, async () => {
        const isApproval = action === 'approval';
        const reply = 'Synthetic approved tool completion.';
        if (isApproval) {
          model.scriptTurn([claudeText(reply)]);
          expect(await client.sendPermissionDecision({
            chatId, clientRequestId: crypto.randomUUID(), permissionOccurrenceId, allow: true, alwaysAllow: false,
          })).toMatchObject({ status: 'accepted' });
        } else {
          expect(await client.stopChat({ chatId, clientRequestId: crypto.randomUUID() }))
            .toMatchObject({ outcome: 'interrupt-requested' });
        }
        const terminal = await client.waitForTurnTerminal(chatId, turn.turnId, {
          afterIndex: cursor, timeoutMs: LIVE_TURN_TIMEOUT_MS,
        });
        expect(terminal.type).toBe('agent-run-finished');
        const terminalPermission = (message: ChatMessage) => (
          message.type === 'permission-resolved' || message.type === 'permission-cancelled' || message.type === 'permission-expired'
        ) && message.permissionOccurrenceId === permissionOccurrenceId;
        // Stop can settle the core run before the CLI publishes the cancellation.
        const publication = await client.waitForEvent(
          (event): event is ChatMessagesMessage => event.type === 'chat-messages'
            && event.chatId === chatId && event.transcriptViewId === permission.transcript.transcriptViewId
            && event.messages.some(({ message }) => terminalPermission(message)),
          `permission ${action} of the owning Claude occurrence`,
          { afterIndex: cursor, timeoutMs: LIVE_TURN_TIMEOUT_MS },
        );
        const page = await client.getMessages(chatId);
        expect(page.transcriptViewId).toBe(permission.transcript.transcriptViewId);
        const requested = expectPublishedRow(client, page, cursor, (message) => message.type === 'permission-request'
          && message.permissionOccurrenceId === permissionOccurrenceId);
        const update = expectPublishedRow(client, page, cursor, terminalPermission);
        expect(update.message).toMatchObject(isApproval
          ? { type: 'permission-resolved', allowed: true }
          : { type: 'permission-cancelled', reason: 'cancelled' });
        expect(update.ordinal).toBeGreaterThan(requested.ordinal);
        if (isApproval) {
          const events = client.eventsSince(cursor);
          expect(events.indexOf(terminal)).toBeGreaterThan(events.indexOf(publication));
          const completion = expectPublishedRow(client, page, cursor, (message) => message.type === 'assistant-message'
            && message.content === reply);
          expect(completion.ordinal).toBeGreaterThan(update.ordinal);
        }
        expect((await client.getChatSnapshot(chatId, 0)).transientFeed.rows).toEqual([]);
        expect(await Bun.file(join(executionDirs.project, file)).exists()).toBe(isApproval);
      });
    });
  },
  90_000,
);
