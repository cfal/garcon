import { describe, expect, it } from 'bun:test';
import {
  ChatOperationalNoticeMessage,
  ChatActivityUpdatedMessage,
  ChatListRefreshRequestedMessage,
  ChatBoardsInvalidatedMessage,
  ChatPreamblesInvalidatedMessage,
  ChatScriptPermissionsInvalidatedMessage,
  ChatReloadProgressMessage,
  PreamblesInvalidatedMessage,
  parseServerWsMessage,
  TranscriptSearchStatusMessage,
} from '../ws-events.ts';
import { ChatReloadCancelRequest, parseClientWsMessage } from '../ws-requests.ts';
import { WorkflowsInvalidatedMessage } from '../ws-revision-invalidations.ts';

it('round-trips every chat activity status and rejects absent or unknown values', () => {
  for (const status of [null, 'working', 'complete', 'error', 'pending-user-action']) {
    const message = new ChatActivityUpdatedMessage('chat-1', status);
    expect(parseServerWsMessage(JSON.parse(JSON.stringify(message)))).toEqual(message);
  }
  const active = new ChatActivityUpdatedMessage('chat-1', 'working', '2026-09-07T00:00:00.000Z');
  expect(parseServerWsMessage(JSON.parse(JSON.stringify(active)))).toEqual(active);
  expect(parseServerWsMessage({ ...active, activeOrderAt: 123 })).toBeNull();
  for (const activityStatus of [undefined, 'idle', true, 1]) {
    expect(parseServerWsMessage({ type: 'chat-activity-updated', chatId: 'chat-1', activityStatus })).toBeNull();
  }
  expect(parseServerWsMessage({ type: 'chat-activity-updated', chatId: '', activityStatus: null })).toBeNull();
});

it('round-trips execution settings invalidations', () => {
  const event = new ChatListRefreshRequestedMessage('execution-settings-updated', '1783725900000200');
  expect(parseServerWsMessage(JSON.parse(JSON.stringify(event)))).toEqual(event);
});

it('round-trips parent invalidations only with a chat target', () => {
  const event = new ChatListRefreshRequestedMessage('parent-updated', '1783725900000200');
  expect(parseServerWsMessage(JSON.parse(JSON.stringify(event)))).toEqual(event);
  expect(parseServerWsMessage({ ...event, chatId: null })).toBeNull();
});

it('round-trips workspace metadata repair without accepting missing targets for chat mutations', () => {
  const event = new ChatListRefreshRequestedMessage('metadata-repaired', null);
  expect(parseServerWsMessage(JSON.parse(JSON.stringify(event)))).toEqual(event);
  expect(parseServerWsMessage({ ...event, chatId: 'chat-1' })).toBeNull();
  expect(parseServerWsMessage({ ...event, chatId: undefined })).toBeNull();
  expect(parseServerWsMessage({ ...event, reason: 'execution-settings-updated' })).toBeNull();
});

describe('parseServerWsMessage chat-reload-progress', () => {
  it('round-trips each phase and rejects malformed progress', () => {
    for (const phase of ['preparing', 'reading', 'saving']) {
      const event = new ChatReloadProgressMessage('req-1', '1783725900000200', phase, 42);
      expect(parseServerWsMessage(JSON.parse(JSON.stringify(event)))).toEqual(event);
    }
    const valid = { type: 'chat-reload-progress', clientRequestId: 'req-1', chatId: 'chat-1', phase: 'reading', rows: 0 };
    expect(parseServerWsMessage({ ...valid, phase: 'cutting-over' })).toBeNull();
    expect(parseServerWsMessage({ ...valid, rows: -1 })).toBeNull();
    expect(parseServerWsMessage({ ...valid, rows: 1.5 })).toBeNull();
    expect(parseServerWsMessage({ ...valid, clientRequestId: '' })).toBeNull();
  });
});

describe('parseClientWsMessage chat-reload-cancel', () => {
  it('parses the reload it cancels', () => {
    expect(parseClientWsMessage({
      type: 'chat-reload-cancel',
      chatId: 'chat-1',
      reloadRequestId: 'req-1',
    })).toEqual(new ChatReloadCancelRequest('chat-1', 'req-1'));
    expect(parseClientWsMessage({ type: 'chat-reload-cancel', chatId: 'chat-1', reloadRequestId: 7 }))
      .toEqual(new ChatReloadCancelRequest('chat-1', null));
  });
});

describe('parseServerWsMessage chat-boards-invalidated', () => {
  it('round-trips only canonical revisions and closed reasons', () => {
    expect(parseServerWsMessage({
      type: 'chat-boards-invalidated',
      revision: 3,
      reason: 'updated',
    })).toEqual(new ChatBoardsInvalidatedMessage(3, 'updated'));
    expect(parseServerWsMessage({
      type: 'chat-boards-invalidated',
      revision: -1,
      reason: 'updated',
    })).toBeNull();
    expect(parseServerWsMessage({
      type: 'chat-boards-invalidated',
      revision: 3,
      reason: 'changed',
    })).toBeNull();
    expect(parseServerWsMessage({
      type: 'chat-boards-invalidated',
      revision: 3,
      reason: 'updated',
      catalog: {},
    })).toBeNull();
  });
});

describe('parseServerWsMessage preambles-invalidated', () => {
  it('parses only the closed invalidation reasons', () => {
    expect(parseServerWsMessage({
      type: 'preambles-invalidated',
      reason: 'reordered',
    })).toEqual(new PreamblesInvalidatedMessage('reordered'));
    expect(parseServerWsMessage({
      type: 'preambles-invalidated',
      reason: 'applied',
    })).toBeNull();
  });

  it('routes script permission changes by chat without carrying approval data', () => {
    const type = 'chat-script-permissions-invalidated';
    const chatId = '1783725900000200';
    expect(parseServerWsMessage({ type, chatId })).toEqual(new ChatScriptPermissionsInvalidatedMessage(chatId));
    for (const invalid of [null, undefined, '', 'chat-1', 1783725900000200]) {
      expect(parseServerWsMessage({ type, chatId: invalid })).toBeNull();
    }
  });

  it('parses the body-free per-chat selection invalidation strictly', () => {
    expect(parseServerWsMessage({
      type: 'chat-preambles-invalidated',
      chatId: '1783725900000200',
      revision: 3,
    })).toEqual(new ChatPreamblesInvalidatedMessage('1783725900000200', 3));
    expect(parseServerWsMessage({
      type: 'chat-preambles-invalidated',
      chatId: '1783725900000200',
      revision: -1,
    })).toBeNull();
    expect(parseServerWsMessage({
      type: 'chat-preambles-invalidated',
      chatId: '',
      revision: 0,
    })).toBeNull();
    expect(parseServerWsMessage({
      type: 'chat-preambles-invalidated',
      chatId: 'chat-1',
      revision: 0,
    })).toBeNull();
  });
});

describe('parseServerWsMessage workflows-invalidated', () => {
  it('round-trips only a safe nonnegative revision and rejects extra fields', () => {
    for (const revision of [0, 3, 9007199254740991]) {
      const event = new WorkflowsInvalidatedMessage(revision);
      expect(parseServerWsMessage(JSON.parse(JSON.stringify(event)))).toEqual(event);
    }
    for (const invalid of [
      { type: 'workflows-invalidated', revision: -1 },
      { type: 'workflows-invalidated', revision: 0.5 },
      { type: 'workflows-invalidated', revision: '3' },
      { type: 'workflows-invalidated', revision: 9007199254740992 },
      { type: 'workflows-invalidated', revision: null },
      { type: 'workflows-invalidated' },
      { type: 'workflows-invalidated', revision: 3, body: 'private' },
    ]) {
      expect(parseServerWsMessage(invalid)).toBeNull();
    }
  });
});

describe('parseServerWsMessage chat-operational-notice', () => {
  it('parses a complete notice payload', () => {
    const parsed = parseServerWsMessage({
      type: 'chat-operational-notice',
      chatId: 'chat-1',
      noticeType: 'warning',
      content: 'Carryover context was compacted.',
      timestamp: '2026-06-01T00:00:00.000Z',
      detail: { type: 'carryover-compaction-started' },
    });

    expect(parsed).toBeInstanceOf(ChatOperationalNoticeMessage);
    expect(parsed).toMatchObject({
      chatId: 'chat-1',
      noticeType: 'warning',
      content: 'Carryover context was compacted.',
      timestamp: '2026-06-01T00:00:00.000Z',
      detail: { type: 'carryover-compaction-started' },
    });
  });

  it('parses an informational notice', () => {
    expect(parseServerWsMessage({
      type: 'chat-operational-notice',
      chatId: 'chat-1',
      noticeType: 'info',
      content: 'Compacting earlier chat history.',
    })).toMatchObject({
      chatId: 'chat-1',
      noticeType: 'info',
      content: 'Compacting earlier chat history.',
    });
  });

  it('rejects an unknown notice type', () => {
    expect(parseServerWsMessage({
      type: 'chat-operational-notice',
      chatId: 'chat-1',
      noticeType: 'progress',
      content: 'nope',
    })).toBeNull();
  });

  it.each([
    { type: 'native-transcript-drift' },
    { type: 'project-unavailable', projectPath: '/workspace/missing', reason: 'not-found' },
  ])('parses the $type detail', (detail) => {
    expect(parseServerWsMessage({
      type: 'chat-operational-notice',
      chatId: 'chat-1',
      noticeType: 'warning',
      content: 'fallback',
      detail,
    })).toMatchObject({ detail });
  });

  it.each([
    { type: 'unknown' },
    { type: 'native-transcript-drift', extra: true },
    { type: 'project-unavailable', projectPath: '', reason: 'not-found' },
    { type: 'project-unavailable', projectPath: '/workspace/missing', reason: 'unknown' },
  ])('rejects malformed notice detail %#', (detail) => {
    expect(parseServerWsMessage({
      type: 'chat-operational-notice',
      chatId: 'chat-1',
      noticeType: 'info',
      content: 'fallback',
      detail,
    })).toBeNull();
  });

  it('rejects an empty notice content', () => {
    expect(parseServerWsMessage({
      type: 'chat-operational-notice',
      chatId: 'chat-1',
      noticeType: 'error',
      content: '   ',
    })).toBeNull();
  });
});

describe('parseServerWsMessage transcript-search-status', () => {
  const status = {
    version: 1,
    phase: 'rebuilding',
    chats: { total: 12, indexed: 3, pending: 7, failed: 1, unindexed: 1 },
    queuedJobs: 2,
    resync: { completedChats: 4, totalChats: 10 },
    backlogRows: 42,
    activeChat: { position: 8, total: 20 },
    lastErrorCode: null,
    updatedAt: '2026-08-19T00:00:00.000Z',
  };

  it('[TLV5-SEARCH.09-WS-01] round-trips a complete status payload', () => {
    const parsed = parseServerWsMessage(new TranscriptSearchStatusMessage(status));

    expect(parsed).toBeInstanceOf(TranscriptSearchStatusMessage);
    expect(parsed).toEqual(new TranscriptSearchStatusMessage(status));
  });

  it('[TLV5-SEARCH.09-WS-02] rejects malformed status payloads without throwing', () => {
    const malformed = [
      { ...status, phase: 'unknown' },
      { ...status, chats: { ...status.chats, pending: -1 } },
      { ...status, activeChat: { position: 3, total: 2 } },
      { ...status, activeChat: undefined },
      { ...status, resync: undefined },
    ];

    for (const candidate of malformed) {
      expect(parseServerWsMessage({
        type: 'transcript-search-status',
        status: candidate,
      })).toBeNull();
    }
  });
});
