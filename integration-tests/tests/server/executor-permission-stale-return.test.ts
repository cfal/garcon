import { expect, test } from 'bun:test';
import type { PermissionDecisionCommandRequest, StartChatCommandRequest, StartChatCommandResponse } from '../../../contract/chat-command-contracts.js';
import { BashToolUseMessage } from '../../../contract/chat-types.js';
import type { ExecutorConnection, ExecutorSnapshot } from '../../../contract/executors.js';
import type { ChatTransientFeedMutationMessage, ExecutorsChangedMessage } from '../../../contract/ws-events.js';
import { AgentCallError, type AgentPermissionResponseRef } from '../../../legacy/server-agents/interface/src/index.js';
import { integrationFixture } from '../../../legacy/server/remote/__tests__/integration-fixture.js';
import { servePairedRuntime } from '../../../legacy/server/remote/__tests__/runtime-adapter.js';
import { tcpLinkProxy } from '../../../legacy/server/remote/__tests__/tcp-link-proxy.js';
import { ProducerRelay } from '../../../legacy/server/remote/server/producer-relay.js';
import { createExecutorSecret, executorConnectionUrl, parseConnectionUrl } from '../../../legacy/server/remote/transport/connection-url.js';
import { RpcReplyJournal } from '../../../legacy/server/remote/transport/rpc-journal.js';
import type { ExecutorRpcRequest } from '../../../legacy/server/remote/transport/rpc-protocol.js';
import { WebSocketLink } from '../../../legacy/server/remote/transport/websocket-link.js';
import { withTimeout } from '../../support/deferred.js';
import { remoteBackendsForTrace } from '../../support/execution-backend.js';
import { observePending } from '../../support/executor-bulk-fixture.js';
import { withIntegrationFixture } from '../../support/integration-fixture.js';
import { rejectionOf } from '../../support/promise-assertions.js';

const occurrence = '11111111-1111-4111-8111-111111111111';
const time = '2026-09-23T00:00:00.000Z';
const oldCommand = 'pwd';
const nextCommand = 'ls';
const unknown = {
  status: 500,
  body: {
    errorCode: 'PERMISSION_DECISION_OUTCOME_UNKNOWN', retryable: false,
    error: 'Permission decision delivery could not be confirmed. Inspect the chat before deciding what to do next.',
  },
};

for (const backend of remoteBackendsForTrace()) {
  test(`a retired permission preserves uncertain delivery and cannot resolve its reused successor (${backend})`, async () => {
    await withIntegrationFixture(`permission-stale-return-${backend}`, async fixture => {
      const { client, dirs, garcon } = fixture;
      const observer = await fixture.connectObserver('permission-returns');
      const browsers = [client, observer] as const;
      const outbound = backend === 'remote-controller-dials';
      const register = (direction: 'controller-connects' | 'executor-connects', connectionUrl?: string) =>
        client.post<ExecutorConnection & { id: string }>('/api/v1/executors', { label: 'Permission peer', direction, noTls: true, connectionUrl });
      const inbound = outbound ? null : await register('executor-connects');
      const connection = inbound && parseConnectionUrl(inbound.connectionUrl);
      const secret = connection?.secret ?? createExecutorSecret();
      const worker = new WebSocketLink({ role: 'worker', secret, noTls: true, redialDelaysMs: [50] });
      const relay = new ProducerRelay();
      const journal = new RpcReplyJournal();
      const scopes: ReturnType<typeof servePairedRuntime>[] = [];
      const installed = Promise.withResolvers<ReturnType<typeof integrationFixture>>();
      const first = Promise.withResolvers<string>();
      const next = Promise.withResolvers<string>();
      const received = Promise.withResolvers<void>();
      const release = Promise.withResolvers<void>();
      const calls: { runId: string; allow: boolean }[] = [];
      const deliveries: Extract<ExecutorRpcRequest, { method: 'permissions.respond' }>[] = [];
      let fixturePeer: ReturnType<typeof integrationFixture> | undefined;
      worker.onSession(session => {
        session.onMessage(encoded => {
          const frame = JSON.parse(encoded) as ExecutorRpcRequest;
          if (frame.type === 'request' && frame.method === 'permissions.respond') deliveries.push(frame);
        });
        if (!fixturePeer) {
          fixturePeer = integrationFixture(dirs.project, session.executorId);
          fixturePeer.hooks.start = async request => { first.resolve(request.runId); };
          fixturePeer.hooks.resume = async request => { next.resolve(request.runId); };
          installed.resolve(fixturePeer);
        }
        scopes.push(servePairedRuntime(worker, session, fixturePeer.executor, relay, journal));
      });
      let proxy: Awaited<ReturnType<typeof tcpLinkProxy>> | undefined;
      try {
        const cursor = client.markEvents();
        if (connection) {
          const target = new URL(connection.socketUrl);
          target.protocol = 'ws:';
          target.host = new URL(garcon.baseUrl).host;
          proxy = await tcpLinkProxy(target);
          worker.dial(proxy.url);
        } else {
          proxy = await tcpLinkProxy(new URL(worker.listen(0, '127.0.0.1')));
        }
        const { id: executorId } = inbound ?? await register('controller-connects', executorConnectionUrl(proxy.url, secret));
        const availability = (state: ExecutorSnapshot['availability'], afterIndex: number) =>
          client.waitForEvent((event): event is ExecutorsChangedMessage => event.type === 'executors-changed'
            && event.executors.some(peer => peer.id === executorId && peer.availability === state),
          `permission peer ${state}`, { afterIndex });
        await availability('ready', cursor);
        const peer = await withTimeout(installed.promise, 5_000, () => 'Permission peer did not install its runtime');
        const chatId = fixture.newChatId();
        const start = await client.post<StartChatCommandResponse>('/api/v1/chats/start', {
          origin: 'interactive', clientRequestId: crypto.randomUUID(), clientMessageId: crypto.randomUUID(),
          chatId, executorId, agentId: 'test', projectPath: dirs.project, model: 'synthetic-model', permissionMode: 'default',
          thinkingMode: 'medium', agentSettings: { ownerId: 'test', schemaVersion: 1, values: {} }, command: 'First synthetic turn',
        } satisfies StartChatCommandRequest);
        const oldRun = await withTimeout(first.promise, 5_000, () => 'Worker did not receive the old turn');
        // The transcript view exists once the launch binds; the permission row is the first public evidence of it.
        let transcriptViewId = '';
        let serverInstanceId = '';

        const mark = () => browsers.map(browser => browser.markEvents());
        const publishPermission = (index: number, runId: string, command: string, respond: () => Promise<void>) => {
          peer.nativePublishers[index]!({ type: 'permission', runId,
            lifecycle: { kind: 'requested', permissionOccurrenceId: occurrence,
              requestedTool: new BashToolUseMessage(time, `synthetic-${index}`, command), options: [] },
            decision: { permissionOccurrenceId: occurrence, async respond(decision) {
              calls.push({ runId, allow: decision.allow });
              await respond();
            } },
          });
        };
        const seePermission = (runId: string, command: string, cursors: readonly number[]) =>
          Promise.all(browsers.map(async (browser, index) => {
            const event = await browser.waitForEvent((message): message is ChatTransientFeedMutationMessage =>
              message.type === 'chat-transient-feed-mutation' && message.chatId === chatId
              && message.mutation.kind === 'upsert', `permission upsert on browser ${index + 1}`,
            { afterIndex: cursors[index] });
            expect(event).toMatchObject({ chatId, serverInstanceId, transcriptViewId, mutation: { kind: 'upsert', row: {
              runId, permissionOccurrenceId: occurrence, transcript: { transcriptViewId },
              message: { type: 'permission-request', permissionOccurrenceId: occurrence,
                requestedTool: { type: 'bash-tool-use', command } },
            } } });
          }));
        const seeRemoval = (cursors: readonly number[]) => Promise.all(browsers.map((browser, index) =>
          browser.waitForEvent((event): event is ChatTransientFeedMutationMessage => event.type === 'chat-transient-feed-mutation'
            && event.chatId === chatId && event.transcriptViewId === transcriptViewId && event.serverInstanceId === serverInstanceId
            && event.mutation.kind === 'remove' && event.mutation.permissionOccurrenceId === occurrence,
          `permission removal on browser ${index + 1}`, { afterIndex: cursors[index] })));
        const permissionRef = (runId: string): AgentPermissionResponseRef => {
          const requests = peer.published.flatMap(({ event }) => event.type === 'permission' && event.runId === runId
            && event.lifecycle.kind === 'requested' && event.decision ? [event.decision] : []);
          expect(requests).toHaveLength(1);
          expect(requests[0]!.permissionOccurrenceId).toBe(occurrence);
          return requests[0]!.response;
        };
        const receivedDecisions = () => deliveries.map(({ request }) => request);
        const permissionRows = async () => (await client.getMessages(chatId)).messages
          .map(row => row.message).filter(message => message.type === 'permission-resolved');
        const checkSockets = async (cursors: readonly number[], expected: {
          removals: number; confirmations: boolean[]; finished: string[];
        }) => {
          await Promise.all(browsers.map(async (browser, index) => {
            await browser.ping();
            const window = browser.eventsSince(cursors[index]);
            const removals = window.flatMap(event => event.type === 'chat-transient-feed-mutation'
              && event.chatId === chatId && event.mutation.kind === 'remove'
              ? [[event.serverInstanceId, event.transcriptViewId, event.mutation.permissionOccurrenceId]] : []);
            expect(removals).toEqual(Array.from({ length: expected.removals },
              () => [serverInstanceId, transcriptViewId, occurrence]));
            const confirmations = window.flatMap(event => event.type === 'chat-messages' && event.chatId === chatId
              ? event.messages.flatMap(({ message }) => message.type === 'permission-resolved'
                ? [[event.transcriptViewId, message.permissionOccurrenceId, message.allowed]] : []) : []);
            expect(confirmations).toEqual(expected.confirmations.map(allowed => [transcriptViewId, occurrence, allowed]));
            const terminals = window.flatMap(event => (event.type === 'agent-run-finished' || event.type === 'agent-run-failed')
              && event.chatId === chatId ? [[event.type, event.turnId]] : []);
            expect(terminals).toEqual(expected.finished.map(turnId => ['agent-run-finished', turnId]));
          }));
        };
        const decision = (runId: string, allow: boolean): PermissionDecisionCommandRequest => ({
          clientRequestId: crypto.randomUUID(), chatId, permissionOccurrenceId: occurrence, allow, alwaysAllow: false,
          control: { runId, chatId, permissionOccurrenceId: occurrence, serverInstanceId },
        });
        const oldCursor = mark();
        publishPermission(0, oldRun, oldCommand, async () => {
          received.resolve();
          await release.promise;
          throw new AgentCallError('unknown', 'Synthetic uncertain permission response');
        });
        await client.waitForTransientPermission(chatId, row => row.runId === oldRun, { afterIndex: oldCursor[0] });
        ({ transcriptViewId, serverInstanceId } = (await client.getChatSnapshot(chatId, 0)).transientFeed);
        expect(transcriptViewId).not.toStartWith('pending:');
        await seePermission(oldRun, oldCommand, oldCursor);
        for (const subscribed of await Promise.all(browsers.map(browser => browser.subscribe(chatId, transcriptViewId, 0)))) {
          expect(subscribed).toMatchObject({ chatId, transcriptViewId, transientFeed: { serverInstanceId, rows: [{
            runId: oldRun, permissionOccurrenceId: occurrence, transcript: { transcriptViewId },
            message: { type: 'permission-request', requestedTool: { command: oldCommand } },
          }] } });
        }
        const oldDelivery = { response: permissionRef(oldRun), decision: { allow: true, alwaysAllow: false } };
        const original = decision(oldRun, true);
        const answering = observePending(rejectionOf(client.sendPermissionDecision(original)));
        await withTimeout(Promise.race([received.promise, answering.result.then(result => {
          throw new Error(`HTTP decision returned before worker entry: ${JSON.stringify(result)}`);
        })]), 5_000, () => 'Worker never received the old permission decision');
        expect(receivedDecisions()).toEqual([oldDelivery]);
        expect(calls).toEqual([{ runId: oldRun, allow: true }]);

        // The HTTP decision holds the chat key; only the provider can end this turn here.
        const retiring = mark();
        peer.nativePublishers[0]!({ type: 'permission', runId: oldRun,
          lifecycle: { kind: 'cancelled', permissionOccurrenceId: occurrence, reason: null } });
        peer.nativePublishers[0]!({ type: 'run-ended', runId: oldRun, outcome: 'finished' });
        await seeRemoval(retiring);
        for (const [index, browser] of browsers.entries()) {
          expect(await browser.waitForTurnTerminal(chatId, start.turnId, { afterIndex: retiring[index] }))
            .toMatchObject({ type: 'agent-run-finished', chatId, turnId: start.turnId });
          expect((await browser.getChatSnapshot(chatId, 0)).transientFeed.rows).toEqual([]);
        }
        expect(answering.settled).toBe(false);
        await checkSockets(oldCursor, { removals: 1, confirmations: [], finished: [start.turnId] });
        expect(await permissionRows()).toEqual([]);
        expect(answering.settled).toBe(false);
        release.resolve();
        const outcome = await withTimeout(answering.result, 5_000, () => 'Public caller did not receive the uncertain reply');
        console.log(`${backend}: one old decision, retirement on both sockets before reply; HTTP ${JSON.stringify(outcome)}`);
        expect(outcome).toMatchObject(unknown);
        expect(receivedDecisions()).toEqual([oldDelivery]);
        expect(calls).toEqual([{ runId: oldRun, allow: true }]);
        expect(await permissionRows()).toEqual([]);
        await checkSockets(oldCursor, { removals: 1, confirmations: [], finished: [start.turnId] });

        const resumed = await client.runChat({ chatId, transcriptViewId, clientRequestId: crypto.randomUUID(),
          clientMessageId: crypto.randomUUID(), command: 'Second synthetic turn' });
        const nextRun = await withTimeout(next.promise, 5_000, () => 'Worker did not receive the successor turn');
        expect(nextRun).not.toBe(oldRun);
        const nextCursor = mark();
        publishPermission(1, nextRun, nextCommand, async () => {});
        await seePermission(nextRun, nextCommand, nextCursor);
        const nextDelivery = { response: permissionRef(nextRun), decision: { allow: false, alwaysAllow: false } };
        expect(nextDelivery.response.id).not.toBe(oldDelivery.response.id);
        expect(await rejectionOf(client.sendPermissionDecision(original))).toMatchObject(unknown);
        expect(calls).toEqual([{ runId: oldRun, allow: true }]);

        const lost = client.markEvents();
        proxy.refuseConnections();
        proxy.disconnect();
        await availability('reconnecting', lost);
        const own = decision(nextRun, false);
        expect(await rejectionOf(client.sendPermissionDecision(own))).toMatchObject({
          status: 503, body: { errorCode: 'PERMISSION_DECISION_NOT_DELIVERED', retryable: true,
            error: 'The executor is unavailable, so the permission decision was not sent. The request is still pending; answer it again once the executor reconnects.' },
        });
        expect(receivedDecisions()).toEqual([oldDelivery]);
        expect(calls).toEqual([{ runId: oldRun, allow: true }]);
        for (const browser of browsers) {
          expect((await browser.getChatSnapshot(chatId, 0)).transientFeed.rows)
            .toMatchObject([{ runId: nextRun, permissionOccurrenceId: occurrence, transcript: { transcriptViewId },
              message: { requestedTool: { command: nextCommand } } }]);
        }
        expect(await permissionRows()).toEqual([]);
        await checkSockets(nextCursor, { removals: 0, confirmations: [], finished: [] });
        const reconnected = client.markEvents();
        proxy.acceptConnections();
        await availability('ready', reconnected);
        const settled = mark();
        expect(await client.sendPermissionDecision(own)).toMatchObject({
          commandType: 'permission-decision', chatId, clientRequestId: own.clientRequestId, status: 'accepted',
        });
        await seeRemoval(settled);
        expect(receivedDecisions()).toEqual([oldDelivery, nextDelivery]);
        expect(calls).toEqual([{ runId: oldRun, allow: true }, { runId: nextRun, allow: false }]);
        expect(await permissionRows()).toMatchObject([{ permissionOccurrenceId: occurrence, allowed: false }]);
        peer.nativePublishers[1]!({ type: 'run-ended', runId: nextRun, outcome: 'finished' });
        for (const [index, browser] of browsers.entries()) {
          expect(await browser.waitForTurnTerminal(chatId, resumed.turnId, { afterIndex: settled[index] }))
            .toMatchObject({ type: 'agent-run-finished', chatId, turnId: resumed.turnId });
        }
        await checkSockets(nextCursor, { removals: 1, confirmations: [false], finished: [resumed.turnId] });
      } finally {
        release.resolve();
        await worker.dispose();
        await Promise.all(scopes.map(scope => scope.dispose()));
        relay.dispose();
        journal.dispose();
        await fixturePeer?.executor.dispose();
        await proxy?.close();
      }
    }, { executionBackend: 'in-process' });
  }, 65_000);
}
