import { readFile, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { describe, expect, test } from 'bun:test';
import type { PermissionRequestMessage } from '../../../contract/chat-types.js';
import type { ChatMessagesMessage } from '../../../contract/ws-events.js';
import { messagesOfType } from '../../support/chat-assertions.js';
import { chatCompletionsText, chatCompletionsToolUse } from '../../support/fake-chat-completions-model.js';
import type { GarconTestClient } from '../../support/garcon-client.js';
import { withIntegrationFixture, type IntegrationFixture } from '../../support/integration-fixture.js';
import { LIVE_TURN_TIMEOUT_MS, waitForVisibleResponse } from '../../support/live-agent.js';
import { withApprovalTools } from '../../support/opencode-approval-fixture.js';
import { OPENCODE_GLOBAL_EVENT_CAPTURE, type OpenCodePermissionReplyIdentity } from '../../support/opencode-process-supervisor.js';
import { OpenCodeTransportController } from '../../support/opencode-transport-controller.js';
import { rejectionOf } from '../../support/promise-assertions.js';
import { openCodeNativeSession, openCodePaths, scriptedOpenCodeStartRequest, startScriptedOpenCodeTestEnvironment } from '../../support/scripted-opencode.js';
import { probeTranscriptLedger, transcriptLedgerPath } from '../../support/transcript-ledger-probe.js';

const FORMS = [
  'deny', 'always allow', 'racing 404', 'missing HTTP response', 'missing response before stream reply',
  'HTTP 500 without a stream reply through settlement',
] as const;
const MARKERS = ['first-approval', 'second-approval', 'third-approval'];
const CALL = 'call_parallel_approvals';
const DONE = 'SCRIPTED_OPENCODE_PERMISSION_REPLIES_DONE';
const WAIT = { timeoutMs: LIVE_TURN_TIMEOUT_MS };

describe.skipIf(process.platform !== 'linux')('OpenCode permission replies on the global event stream', () => {
  test.each(FORMS)('retires provider-settled approvals: %s', async (form) => {
    const env = startScriptedOpenCodeTestEnvironment({ proxy: true, captureTransport: true });
    env.model.scriptTurn([chatCompletionsToolUse(CALL, 'parallel_approvals', {})]);
    const step = env.model.scriptHeldTurn([chatCompletionsText(DONE)]);
    let passed = false;
    try {
      await withIntegrationFixture('opencode-permission-replies', async (fixture) => {
        const { client } = fixture;
        const chatId = fixture.newChatId();
        const cursor = client.markEvents();
        const turn = await client.startChat(scriptedOpenCodeStartRequest({
          chatId, projectPath: fixture.executionDirs.project, permissionMode: 'default', command: 'Ask for concurrent approvals.',
        }));
        const approvals = await Promise.all(MARKERS.map(marker =>
          client.waitForTransientPermission(chatId, row => approvalMarker(row.message) === marker, { ...WAIT, afterIndex: cursor })));
        const [first, sibling, other] = [approvals[0]!, approvals[1]!, approvals[2]!];
        const snapshot = await client.getChatSnapshot(chatId, 0);
        expect(occurrences(snapshot.transientFeed.rows.map(row => row.message))).toEqual(occurrences(approvals.map(row => row.message)));
        const transport = OpenCodeTransportController.forFixture(fixture);
        const requests = await nativePermissionRequests(fixture);
        const firstRequest = requests.get(MARKERS[0]!)!;
        const firstPath = `/session/${firstRequest.sessionID}/permission/${firstRequest.requestID}/reply`;
        const siblingPath = `/session/${firstRequest.sessionID}/permission/${requests.get(MARKERS[1]!)!.requestID}/reply`;
        const replyArrivesLate = form === 'missing response before stream reply';
        const settlesWithoutReply = form === 'HTTP 500 without a stream reply through settlement';
        const expectsUnknown = replyArrivesLate || settlesWithoutReply || form === 'missing HTTP response';
        const allow = replyArrivesLate || settlesWithoutReply || form === 'always allow';
        const reason = allow ? 'provider-replied-always' : 'provider-replied-reject';
        const answer = (row: typeof first, value: boolean, alwaysAllow = false) => client.sendPermissionDecision({
          chatId, clientRequestId: crypto.randomUUID(), permissionOccurrenceId: row.permissionOccurrenceId,
          allow: value, alwaysAllow,
          control: { chatId, serverInstanceId: snapshot.transientFeed.serverInstanceId, runId: row.runId, permissionOccurrenceId: row.permissionOccurrenceId },
        });

        if (form === 'racing 404') {
          const connection = await transport.activeGlobalConnectionId();
          await transport.holdGlobalStreamThroughMarkers(connection, 'permission.replied', CALL);
          expect(await answer(first, false)).toMatchObject({ status: 'accepted' });
          await transport.waitForEndMarkerBuffered(connection);
          await transport.holdNextResponse(siblingPath, { beforeHeaders: true });
          const refused = rejectionOf(answer(sibling, true));
          void refused.catch(() => {});
          const response = await transport.heldResponse(siblingPath);
          expect(response.status).toBe(404);
          let cancelledBeforeResponse: string[];
          try {
            await transport.releaseGlobalConnection(connection);
            await waitForToolResult(client, chatId, cursor);
            cancelledBeforeResponse = cancelled(await client.getMessages(chatId));
          } finally {
            await transport.releaseResponse(response.id);
          }
          expect(await refused).toMatchObject(notActionable);
          expect(cancelledBeforeResponse).toEqual([other.permissionOccurrenceId]);
        } else if (replyArrivesLate || settlesWithoutReply) {
          const connection = await transport.activeGlobalConnectionId();
          await transport.holdGlobalStreamThroughMarkers(connection, 'permission.replied', CALL);
          let omitted: number | undefined;
          try {
            await transport.holdNextResponse(firstPath, { beforeHeaders: true });
            const unknown = rejectionOf(answer(first, true, true));
            void unknown.catch(() => {});
            const response = await transport.heldResponse(firstPath);
            expect(response.status).toBe(204);
            await transport.waitForEndMarkerBuffered(connection);
            if (settlesWithoutReply) await transport.replaceResponseWithServerError(response.id);
            else await transport.dropResponse(response.id);
            expect(await unknown).toMatchObject(outcomeUnknown);
            expect(cancelled(await client.getMessages(chatId))).toEqual([]);
          } finally {
            if (settlesWithoutReply) omitted = await transport.releaseWithoutPermissionReply(connection, firstRequest);
            else await transport.releaseGlobalConnection(connection);
          }
          if (settlesWithoutReply) expect(omitted).toBe(1);
          await waitForToolResult(client, chatId, cursor);
          expect(cancelled(await client.getMessages(chatId))).toEqual(occurrences([sibling.message, other.message]));
        } else {
          await transport.holdNextResponse(firstPath, { beforeHeaders: true });
          const pending = answer(first, allow, allow);
          void pending.catch(() => {});
          const response = await transport.heldResponse(firstPath);
          expect(response.status).toBe(204);
          try {
            await waitForToolResult(client, chatId, cursor);
            const intermediate = await client.getMessages(chatId);
            expect(cancelled(intermediate)).toEqual(occurrences([sibling.message, other.message]));
            expect(messagesOfType(intermediate.messages, 'permission-resolved')).toEqual([]);
          } finally {
            if (form === 'missing HTTP response') await transport.dropResponse(response.id);
            else await transport.releaseResponse(response.id);
          }
          if (form === 'missing HTTP response') {
            expect(await rejectionOf(pending)).toMatchObject(outcomeUnknown);
          } else {
            expect(await pending).toMatchObject({ status: 'accepted' });
            await transport.holdNextResponse(siblingPath, { beforeHeaders: true });
            expect(await rejectionOf(answer(sibling, true))).toMatchObject(notActionable);
          }
        }

        const modelRequest = await step.requested;
        expect(modelRequest.toolResults).toEqual([expect.objectContaining({ toolCallId: CALL, content: expect.any(String) })]);
        expect(JSON.parse(modelRequest.toolResults[0]!.content)).toEqual(Object.fromEntries(MARKERS.map((marker) => [
          marker, allow ? 'allowed' : 'Tool.Error: User denied tool use',
        ])));
        const expected = occurrences([sibling.message, other.message]);
        await Promise.all(expected.map(id => client.waitForEvent(
          (event): event is ChatMessagesMessage => event.type === 'chat-messages' && event.chatId === chatId
            && event.messages.some(({ message }) => message.type === 'permission-cancelled' && message.permissionOccurrenceId === id),
          `the OpenCode cancellation of ${id}`, { ...WAIT, afterIndex: cursor },
        )));
        expect((await client.getChatSnapshot(chatId, 0)).transientFeed.rows).toEqual([]);
        const ledgerPath = transcriptLedgerPath(fixture.dirs.workspace, chatId);
        const rows = probeTranscriptLedger(ledgerPath);
        expect(rows.filter(row => row.kind === 'permission-cancelled').map(row => row.value)
          .sort((a, b) => String(a.incarnation).localeCompare(String(b.incarnation))))
          .toEqual(expected.map(incarnation => ({ kind: 'cancelled', incarnation, reason })));
        const resolved = expectsUnknown ? [] : [
          expect.objectContaining({ permissionOccurrenceId: first.permissionOccurrenceId, allowed: allow }),
        ];
        expect(messagesOfType((await client.getMessages(chatId)).messages, 'permission-resolved')).toEqual(resolved);
        const socket = client.eventsSince(cursor).flatMap(event => event.type === 'chat-messages' && event.chatId === chatId ? event.messages : []);
        expect(cancelled({ messages: socket })).toEqual(expected);
        const withdrawn = client.eventsSince(cursor).flatMap(event =>
          event.type === 'chat-transient-feed-mutation' && event.chatId === chatId && event.mutation.kind === 'remove'
            ? [event.mutation.permissionOccurrenceId] : []);
        expect(withdrawn.filter(id => expected.includes(id)).sort()).toEqual(expected);
        for (const id of expected) {
          const requested = socket.findIndex(({ message }) => message.type === 'permission-request' && message.permissionOccurrenceId === id);
          const terminal = socket.findIndex(({ message }) => message.type === 'permission-cancelled' && message.permissionOccurrenceId === id);
          expect(requested).toBeGreaterThanOrEqual(0);
          expect(terminal).toBeGreaterThan(requested);
          if (form !== 'racing 404' || id !== sibling.permissionOccurrenceId) {
            expect(terminal).toBeLessThan(socket.findIndex(({ message }) => message.type === 'tool-result' && message.toolId === CALL));
          }
        }

        step.release();
        await waitForVisibleResponse({ fixture, chatId, turnId: turn.turnId, marker: DONE, afterIndex: cursor });
        if (settlesWithoutReply) {
          const id = first.permissionOccurrenceId;
          const ledger = probeTranscriptLedger(ledgerPath)
            .filter(row => (row.kind === 'permission-cancelled' || row.kind === 'permission-resolved') && row.value.incarnation === id)
            .map(row => row.value);
          const socket = client.eventsSince(cursor).flatMap(event =>
            event.type === 'chat-messages' && event.chatId === chatId ? event.messages : [])
            .map(({ message }) => message)
            .filter(message => (message.type === 'permission-cancelled' || message.type === 'permission-resolved')
              && message.permissionOccurrenceId === id);
          expect({ ledger, socket }).toEqual({ ledger: [], socket: [] });
        }
        const transcript = await client.getMessages(chatId);
        expect(cancelled(transcript)).toEqual(expected);
        expect(messagesOfType(transcript.messages, 'permission-resolved')).toEqual(resolved);
      }, withApprovalTools(env, { parallel_approvals: MARKERS }, ['*-approval']));
      passed = true;
    } finally {
      step.release();
      try { env.dispose(); } catch (error) {
        if (passed) throw error;
        console.error(error);
      }
    }
  }, 120_000);

  test('cancels an unsupported provider form during a multi-tool Code Mode script', async () => {
    const env = startScriptedOpenCodeTestEnvironment({ proxy: true });
    env.model.scriptTurn([chatCompletionsToolUse('call_search', 'execute', {
      code: 'await tools.read({path:"seed.txt"}); await tools.websearch({query:"synthetic fixture"})',
    })]);
    env.model.scriptTurn([chatCompletionsText(DONE)]);
    try {
      await withIntegrationFixture('opencode-code-mode-search', async (fixture) => {
        const { client } = fixture;
        const chatId = fixture.newChatId();
        const cursor = client.markEvents();
        const turn = await client.startChat(scriptedOpenCodeStartRequest({
          chatId, projectPath: fixture.executionDirs.project, command: 'Run a search after reading the file.',
        }));
        const transport = OpenCodeTransportController.forFixture(fixture);
        const { agentSessionId } = await openCodeNativeSession(fixture, chatId);
        const prefix = `/session/${agentSessionId}/form/`;
        await transport.waitForRequest('DELETE', prefix);
        await waitForVisibleResponse({ fixture, chatId, turnId: turn.turnId, marker: DONE, afterIndex: cursor });
        expect((await transport.requests()).filter(request => request.path.startsWith(prefix))).toHaveLength(1);
        expect(env.model.requests()[1]?.toolResults[0]?.content).toContain('Web search cancelled');
        expect(messagesOfType((await client.getMessages(chatId)).messages, 'permission-request')).toEqual([]);
      }, {
        ...env,
        async prepareWorkspace(dirs) {
          await env.prepareWorkspace(dirs);
          await writeFile(join(dirs.project, 'seed.txt'), 'Synthetic fixture');
          const { config } = openCodePaths(dirs);
          const settings = await Bun.file(config).json();
          await writeFile(config, JSON.stringify({ ...settings, experimental: { full_codemode: true } }));
        },
      });
    } finally {
      env.dispose();
    }
  }, 120_000);
});

const notActionable = { status: 409, body: { errorCode: 'PERMISSION_NOT_ACTIONABLE', retryable: false } };
const outcomeUnknown = { status: 500, body: { errorCode: 'PERMISSION_DECISION_OUTCOME_UNKNOWN', retryable: false } };

function occurrences(requests: readonly PermissionRequestMessage[]): string[] {
  return requests.map(row => row.permissionOccurrenceId).sort();
}

function cancelled(page: Pick<ChatMessagesMessage, 'messages'>): string[] {
  return messagesOfType(page.messages, 'permission-cancelled').map(row => row.permissionOccurrenceId).sort();
}

function approvalMarker(message: PermissionRequestMessage): string | undefined {
  const tool = message.requestedTool;
  const patterns = tool.type === 'request-permissions-tool-use' && tool.permissions.patterns;
  return Array.isArray(patterns) && typeof patterns[0] === 'string' ? patterns[0] : undefined;
}

async function waitForToolResult(client: GarconTestClient, chatId: string, cursor: number): Promise<void> {
  await client.waitForEvent(
    (event): event is ChatMessagesMessage => event.type === 'chat-messages' && event.chatId === chatId
      && event.messages.some(({ message }) => message.type === 'tool-result' && message.toolId === CALL),
    'the completed parallel approval tool result', { ...WAIT, afterIndex: cursor },
  );
}

async function nativePermissionRequests(fixture: IntegrationFixture): Promise<Map<string, OpenCodePermissionReplyIdentity>> {
  const pid = [...fixture.executionProcessIds].at(-1);
  const capture = await readFile(join(openCodePaths(fixture.executionDirs).proxy, String(pid), OPENCODE_GLOBAL_EVENT_CAPTURE), 'utf8');
  const chunks = capture.trimEnd().split('\n').flatMap(line => {
    const frame = JSON.parse(line) as { kind: string; data?: string };
    return frame.kind === 'upstream' && frame.data ? [Buffer.from(frame.data, 'base64')] : [];
  });
  const requests = new Map<string, OpenCodePermissionReplyIdentity>();
  for (const line of Buffer.concat(chunks).toString('utf8').split('\n')) {
    if (!line.startsWith('data: ')) continue;
    const payload = JSON.parse(line.slice(6)) as {
      type: string; data: { id: string; sessionID: string; resources: string[] };
    };
    if (payload.type === 'permission.asked') {
      const { id, sessionID, resources } = payload.data;
      requests.set(resources[0]!, { requestID: id, sessionID });
    }
  }
  expect([...requests.keys()].sort()).toEqual([...MARKERS].sort());
  return requests;
}
