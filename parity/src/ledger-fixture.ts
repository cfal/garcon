import { mkdir, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { parseChatId } from '../../contract/chat-id.js';
import { AssistantMessage, BashToolUseMessage, ToolResultMessage, UserMessage } from '../../contract/chat-types.js';
import type { JsonObject } from '../../contract/json.js';
import { CHAT_MESSAGES_MAX_LIMIT } from '../../contract/chat-view.js';
import { LedgerFixture, type LedgerRowDraft } from '../../integration-tests/support/ledger-fixture.js';
import type { ParityDirectories } from './environment.js';

const at = '2026-01-03T12:00:00.000Z';

async function seedLedger(workspace: string, chatId: string, viewId: string, rows: readonly LedgerRowDraft[] = []): Promise<void> {
  const root = join(workspace, 'transcript-ledgers');
  await mkdir(join(root, parseChatId(chatId)), { recursive: true, mode: 0o700 });
  const fixture = new LedgerFixture(root);
  try {
    fixture.initializeCurrentView(chatId, { viewId, createdAt: at, contentStartOrdinal: 1 });
    if (rows.length) fixture.append(chatId, viewId, rows);
  } finally {
    fixture.close();
  }
}

export async function seedTranscriptViews({ workspaceDir }: ParityDirectories, views: Record<string, string>): Promise<void> {
  for (const [chatId, viewId] of Object.entries(views)) await seedLedger(workspaceDir, chatId, viewId);
}

export async function seedReplayPages({ workspaceDir }: ParityDirectories): Promise<void> {
  const chatId = '1000000000000001';
  const viewId = '55555555-5555-4555-8555-555555555555';
  await seedLedger(workspaceDir, chatId, viewId, Array.from({ length: CHAT_MESSAGES_MAX_LIMIT + 2 }, () => ({
    kind: 'provider-row',
    at,
    message: new AssistantMessage(at, 'Synthetic equal reply.'),
  })));
}

export async function seedClaudeDrift({ workspaceDir, projectDir }: ParityDirectories): Promise<void> {
  const chatId = '1000000000000001';
  const viewId = '55555555-5555-4555-8555-555555555555';
  const agentSessionId = '11111111-1111-4111-8111-111111111111';
  const nativePath = join(workspaceDir, 'synthetic-native-history.jsonl');
  const nativeSession = { ownerId: 'claude', schemaVersion: 1, value: { path: nativePath, agentSessionId } };
  const committed = 'Synthetic assistant row already committed to the ledger.';
  const nativeRows = [
    { at, content: committed, uuid: '22222222-2222-4222-8222-222222222222' },
    { at: '2099-01-01T00:00:00.000Z', content: 'Synthetic row only in native history.', uuid: '33333333-3333-4333-8333-333333333333' },
  ];
  await writeFile(nativePath, nativeRows.map((row) => JSON.stringify({
    sessionId: agentSessionId, type: 'assistant', uuid: row.uuid, timestamp: row.at, cwd: projectDir,
    message: { role: 'assistant', content: [{ type: 'text', text: row.content }] },
  })).join('\n') + '\n', { mode: 0o600 });
  await writeFile(join(workspaceDir, 'chats.json'), JSON.stringify({ version: 6, sessions: {
    [chatId]: {
      agentId: 'claude', agentSessionId, nativeSession, agentOwnershipEpoch: 'synthetic-epoch',
      projectPath: projectDir, agentSettingsById: {}, model: 'sonnet', permissionMode: 'default',
      thinkingMode: 'none', carryOverSegments: [], nativeSeedReceipt: null,
      carryOverMigrationQuarantine: null, parentChatId: null, lineage: null,
    },
  } }), { mode: 0o600 });
  await seedLedger(workspaceDir, chatId, viewId, [
    { kind: 'session', at, detail: { agentSessionId, nativeSession, nativeSeedReceipt: null } },
    { kind: 'provider-row', at, message: new AssistantMessage(at, committed) },
  ]);
}

export async function seedScriptPairs({ workspaceDir }: ParityDirectories): Promise<void> {
  const chatId = '1000000000000001';
  const viewId = '66666666-6666-4666-8666-666666666666';
  const first = 'aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa';
  const second = 'bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb';
  const third = 'cccccccc-cccc-4ccc-8ccc-cccccccccccc';
  const executor = 'remote-synthetic';
  const scriptRequest = (invocationId: string, source: JsonObject, kind: 'ordinary' | 'signal') => ({
    kind: 'notice' as const,
    message: 'Agent requested a script',
    detail: { type: 'script-request', invocationId, source, kind },
  });
  const scriptOutcome = (invocationId: string, ordinal: number, fields: JsonObject) => ({
    kind: 'notice' as const,
    message: 'Script completed.',
    detail: {
      type: 'script-outcome', invocationId, requestViewId: viewId, requestOrdinal: ordinal,
      executorId: executor, ...fields,
    },
  });
  const scriptUpdate = (invocationId: string, ordinal: number, fields: JsonObject) => ({
    kind: 'notice' as const,
    message: 'Script update recorded.',
    detail: { type: 'script-update', invocationId, requestViewId: viewId, requestOrdinal: ordinal, ...fields },
  });
  await seedLedger(workspaceDir, chatId, viewId, [
    { kind: 'user-input', at, detail: {
      clientMessageId: null,
      message: new UserMessage(at, 'Synthetic prompt before scripts.'),
      attachments: [], steer: false, preambleBoundary: null, preamblePrefixReceipt: null,
    } },
    { kind: 'provider-row', at, message: new AssistantMessage(at, 'Synthetic reply before scripts.') },
    { ...scriptRequest(first, { code: "return 'synthetic-source-secret'" }, 'ordinary'), at },
    { ...scriptOutcome(first, 3, {
      status: 'ok', returnKind: 'value', effectCount: 0,
    }), at },
    { ...scriptUpdate(first, 3, {
      updateId: 'watch:1', kind: 'watch', status: 'error', count: 1, code: 'WATCH_MEMBER_FAILED',
    }), at },
    { kind: 'provider-row', at, message: new BashToolUseMessage(at, 'bash-adjacent', 'printf synthetic') },
    { kind: 'provider-row', at, message: new ToolResultMessage(at, 'bash-adjacent', { raw: 'synthetic output' }, false) },
    { ...scriptRequest(second, { code: "return read_chat('synthetic-private-target')" }, 'ordinary'), at },
    { ...scriptOutcome(second, 8, {
      status: 'error', returnKind: 'silent', effectCount: 1, code: 'PERMISSION_DENIED',
      line: 2, denialCause: 'executor-limit',
    }), at },
    { ...scriptUpdate(second, 8, {
      updateId: 'watch:1', kind: 'watch', status: 'unknown', count: 3, code: 'WATCH_RESULT_UNAVAILABLE',
    }), at },
    { ...scriptRequest(third, { unavailable: 'rejected', code: 'MIXED_SCRIPT_COMMANDS' }, 'signal'), at },
    { ...scriptOutcome(third, 11, {
      status: 'unknown', returnKind: 'silent', effectCount: 0, code: 'SIGNAL_INVALID',
    }), at },
    { kind: 'user-input', at, detail: {
      clientMessageId: null,
      message: new UserMessage(at, 'Synthetic follow-up prompt.'),
      attachments: [], steer: false, preambleBoundary: null, preamblePrefixReceipt: null,
    } },
    { kind: 'provider-row', at, message: new AssistantMessage(at, 'Synthetic reply after scripts.') },
  ]);
}
