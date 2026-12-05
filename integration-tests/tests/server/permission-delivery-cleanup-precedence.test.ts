import { expect, test } from 'bun:test';
import { Database } from 'bun:sqlite';
import { join } from 'node:path';
import type { ChatActivityUpdatedMessage, ChatProcessingUpdatedMessage } from '../../../contract/ws-events.js';
import { tcpLinkProxy } from '../../../legacy/server/remote/__tests__/tcp-link-proxy.js';
import { waitForBulk } from '../../support/executor-bulk-fixture.js';
import { claudeToolUse } from '../../support/fake-claude-model.js';
import { withIntegrationFixture } from '../../support/integration-fixture.js';
import { liveClaudeStartRequest } from '../../support/live-claude.js';
import { startScriptedClaudeTestEnvironment } from '../../support/scripted-claude.js';

test('reports a definitely undelivered permission when its claim cannot be restored', async () => {
  const environment = await startScriptedClaudeTestEnvironment();
  let proxy: Awaited<ReturnType<typeof tcpLinkProxy>> | undefined;
  const marker = '.permission-must-not-dispatch';
  environment.model.scriptTurn([claudeToolUse('toolu_synthetic_not_dispatched', 'Bash', { command: `touch ${marker}` })]);
  try {
    await withIntegrationFixture('permission-claim-restoration-failure', async fixture => {
      await waitForBulk(fixture);
      const { client, dirs } = fixture;
      const chatId = fixture.newChatId();
      await client.startChat(liveClaudeStartRequest({
        chatId, projectPath: dirs.project, command: 'Synthetic pending permission',
      }));
      const permission = await client.waitForTransientPermission(chatId, () => true);
      const snapshot = await client.getChatSnapshot(chatId, 0);
      expect(snapshot.chat.activityStatus).toBe('pending-user-action');
      const decision = {
        clientRequestId: crypto.randomUUID(), chatId, permissionOccurrenceId: permission.permissionOccurrenceId,
        allow: true, alwaysAllow: false,
        control: {
          serverInstanceId: snapshot.transientFeed.serverInstanceId,
          chatId, runId: permission.runId, permissionOccurrenceId: permission.permissionOccurrenceId,
        },
      };
      const decide = () => client.fetch('/api/v1/chats/permissions/decision', {
        method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify(decision),
      });
      const dbPath = join(dirs.workspace, 'transcript-ledgers', chatId, 'ledger.sqlite');
      const readPermissionRows = () => {
        const db = new Database(dbPath, { readonly: true, create: false });
        try {
          return db.query<{ kind: string; ordinal: number; payload_json: string }, [string]>(
            "SELECT ordinal, kind, payload_json FROM transcript_rows WHERE view_id = ? AND kind LIKE 'permission-%' ORDER BY ordinal",
          ).all(snapshot.transientFeed.transcriptViewId);
        } finally {
          db.close();
        }
      };
      const expectedRows = readPermissionRows();
      expect(expectedRows.map(row => row.kind)).toEqual(['permission-requested']);
      const reconnectCursor = client.markEvents();
      proxy!.refuseConnections();
      proxy!.disconnect();
      await client.waitForEvent(
        (event): event is ChatProcessingUpdatedMessage =>
          event.type === 'chat-processing-updated' && event.chatId === chatId && event.phase === 'reconnecting',
        'the pending permission loses its executor link', { afterIndex: reconnectCursor },
      );
      const claimCursor = client.markEvents();
      const pending = decide();
      let decisionSettled = false;
      const settled = pending.then(
        () => { decisionSettled = true; },
        () => { decisionSettled = true; },
      );
      try {
        await client.waitForEvent(
          (event): event is ChatActivityUpdatedMessage =>
            event.type === 'chat-activity-updated' && event.chatId === chatId && event.activityStatus === 'working',
          'the still-live permission is claimed', { afterIndex: claimCursor, timeoutMs: 8_000 },
        );
        // Fence the warm view through a real history read, without retiring the
        // claim or depending on eviction. Only the unrelated input is edited.
        const db = new Database(dbPath, { readwrite: true, create: false });
        const view = snapshot.transientFeed.transcriptViewId;
        let first: Response;
        try {
          const original = db.query<{ ordinal: number; payload_json: string }, [string]>(
            "SELECT ordinal, payload_json FROM transcript_rows WHERE view_id = ? AND kind = 'user-input' ORDER BY ordinal LIMIT 1",
          ).get(view);
          if (!original) throw new Error('The live permission has no committed input to corrupt');
          const replace = db.prepare(
            "UPDATE transcript_rows SET payload_json = ? WHERE view_id = ? AND ordinal = ? AND kind = 'user-input'",
          );
          expect(replace.run('invalid synthetic JSON', view, original.ordinal).changes).toBe(1);
          try {
            const query = new URLSearchParams({ chatId, transcriptViewId: view, limit: '100' });
            expect(await client.get(`/api/v1/chats/messages?${query}`)).toMatchObject({
              chatId, historyState: { kind: 'degraded', errorCode: 'LEDGER_FENCED', retryable: false },
            });
            expect(decisionSettled).toBe(false);
            first = await pending;
            expect(readPermissionRows()).toEqual(expectedRows);
          } finally {
            expect(replace.run(original.payload_json, view, original.ordinal).changes).toBe(1);
          }
        } finally {
          db.close();
        }
        const body: unknown = await first.json();
        // Same request ID: a definite-failure receipt revalidates the now
        // unactionable claim. An unknown receipt replays 500 instead.
        const replay = await decide();
        const replayed: unknown = await replay.json();
        expect(readPermissionRows()).toEqual(expectedRows);
        expect(environment.model.requestsSince(0)).toHaveLength(1);
        expect(await Bun.file(join(fixture.executionDirs.project, marker)).exists()).toBe(false);
        expect({
          initial: { status: first.status, body },
          replay: { status: replay.status, body: replayed },
        }).toMatchObject({
          initial: { status: 503, body: { errorCode: 'PERMISSION_DECISION_NOT_DELIVERED', retryable: true } },
          replay: { status: 409, body: { errorCode: 'PERMISSION_NOT_ACTIONABLE' } },
        });
        const cleanup = 'Unable to settle permission claim after failed delivery';
        const reportEndsAt = performance.now() + 2_000;
        while (!fixture.garcon.logs.some(line => line.includes(cleanup)) && performance.now() < reportEndsAt) {
          await Bun.sleep(10);
        }
        const lines = fixture.garcon.logs;
        const warning = lines.findIndex(line => line.includes(cleanup));
        expect(warning).toBeGreaterThanOrEqual(0);
        expect(lines.slice(warning, warning + 6).join('\n')).toContain(`Transcript ledger is fenced for chat ${chatId}`);
      } finally {
        proxy!.acceptConnections();
        await settled;
      }
    }, {
      executionBackend: 'remote-executor-dials',
      serverEnvironment: environment.serverEnvironment,
      interceptExecutorConnection: async url => { proxy = await tcpLinkProxy(url); return proxy.url; },
    });
  } finally {
    await proxy?.close();
    environment.dispose();
  }
}, 90_000);
