import { describe, expect, it } from 'bun:test';
import { parseChatListResponse } from '../chat-list.ts';

const CHAT_ID = '1785337200123456';
const CHAT_ID_2 = '1785337200123457';
const RUN_ID = '1785337200123460';
const RUN_ID_2 = '1785337200123461';
const TS = '2026-09-07T00:00:00.000Z';

function response() {
  return {
    sessions: [{
      id: CHAT_ID,
      parentChatId: null,
      lineage: null,
      agentId: 'codex',
      agentOwnershipEpoch: 'epoch-1',
      model: 'gpt-5.4',
      apiProviderId: null,
      modelEndpointId: null,
      modelProtocol: null,
      permissionMode: 'acceptEdits',
      thinkingMode: 'high',
      agentSettings: { ownerId: 'codex', schemaVersion: 1, values: {} },
      title: 'Search work',
      projectPath: '/garcon/.worktrees/deleted',
      orderGroup: 'normal',
      tags: ['cli'],
      activity: { createdAt: TS, lastActivityAt: TS, lastReadAt: null },
      preview: { firstMessage: 'Find it', lastMessage: 'Done' },
      isPinned: false,
      isArchived: false,
      isActive: false,
      isProcessing: false,
      processingPhase: null,
      activityStatus: null,
      canReloadFromNativeHistory: true,
      isUnread: true,
    }],
    total: 1,
    lastSelectedChatId: CHAT_ID,
    workflowRuns: [],
    sidebarOrder: [CHAT_ID],
    workflowRunsAvailable: true,
  };
}

function session(id) {
  return { ...response().sessions[0], id };
}

function run(runId) {
  return {
    projectPath: '/repo',
    executorId: 'local',
    isArchived: false,
    isPinned: false,
    childChatIds: [],
    ownedChatIds: [],
    runId,
    name: 'Release review',
    status: 'running',
    origin: { kind: 'manual' },
    updatedAt: TS,
    journalVersion: 3,
    attention: { running: 1, awaitingDecision: 0, failed: 0, unknown: 0, budgetLimited: 0 },
    hasUnresolvedAttempts: false,
    links: [],
    linksTruncated: false,
  };
}

function chatList(runIds, sidebarOrder, sessions = [session(CHAT_ID)]) {
  return {
    sessions,
    total: sessions.length,
    lastSelectedChatId: null,
    workflowRuns: runIds.map(run),
    sidebarOrder,
    workflowRunsAvailable: true,
  };
}

describe('chat list contract', () => {
  it('accepts null routing ids after loading blank overrides in a chat list', () => {
    expect(parseChatListResponse(response()).sessions[0]).toMatchObject({
      apiProviderId: null,
      modelEndpointId: null,
    });
  });

  it('preserves the active ordering timestamp independently of last activity', () => {
    const value = response();
    const entry = value.sessions[0];
    Object.assign(entry, { isActive: true, isProcessing: true, processingPhase: 'running', activityStatus: 'working' });
    entry.activity.activeOrderAt = '2026-09-06T23:59:00.000Z';
    expect(parseChatListResponse(value)).toEqual(value);
    entry.activity.activeOrderAt = 123;
    expect(() => parseChatListResponse(value)).toThrow('activeOrderAt');
  });

  it('validates nullable activity status independently of unread state', () => {
    for (const activityStatus of [null, 'working', 'complete', 'error', 'pending-user-action']) {
      const value = response();
      value.sessions[0].activityStatus = activityStatus;
      expect(parseChatListResponse(value).sessions[0].activityStatus).toBe(activityStatus);
    }
    for (const activityStatus of [undefined, 'idle', true]) {
      const value = response();
      value.sessions[0].activityStatus = activityStatus;
      expect(() => parseChatListResponse(value)).toThrow('activityStatus');
    }
  });
  it('preserves optional executor identity and rejects malformed explicit IDs', () => {
    for (const executorId of [undefined, null, 'local', '22222222-2222-4222-8222-222222222222']) {
      const value = response();
      if (executorId !== undefined) value.sessions[0].executorId = executorId;
      expect(parseChatListResponse(value)).toEqual(value);
    }
    for (const executorId of ['', 'unconfigured-name', 12]) {
      const value = response();
      value.sessions[0].executorId = executorId;
      expect(() => parseChatListResponse(value)).toThrow('executorId');
    }
  });
  it('parses every field needed for filtering, joining, and resume admission', () => {
    expect(parseChatListResponse(response())).toEqual(response());
  });

  it('keeps delegation independent from fork and handoff lineage', () => {
    for (const kind of ['fork', 'handoff']) {
      const value = response();
      value.sessions[0].parentChatId = '1785337200123457';
      value.sessions[0].lineage = {
        sourceChatId: '1785337200123458', kind, transcriptViewId: 'source-view', ordinal: 42,
      };
      expect(parseChatListResponse(value)).toEqual(value);
    }
  });

  it('rejects missing, malformed, self-referencing and legacy relationships', () => {
    const lineage = {
      sourceChatId: '1785337200123458', kind: 'fork', transcriptViewId: 'source-view', ordinal: 0,
    };
    for (const patch of [
      { parentChatId: undefined }, { lineage: undefined }, { parentChatId: 'invalid' },
      { parentChatId: CHAT_ID }, { lineage: { ...lineage, sourceChatId: CHAT_ID } },
      { lineage: { ...lineage, ordinal: -1 } }, { lineage: { ...lineage, kind: 'delegation' } },
      { parentChat: null }, { parentChat: { chatId: lineage.sourceChatId, relation: 'delegation' } },
    ]) {
      const value = response();
      Object.assign(value.sessions[0], patch);
      expect(() => parseChatListResponse(value)).toThrow();
    }
    for (const field of ['parentChatId', 'lineage']) {
      const value = response();
      delete value.sessions[0][field];
      expect(() => parseChatListResponse(value)).toThrow(field);
    }
  });

  it('preserves persisted timestamp strings for tolerant downstream ordering', () => {
    const value = response();
    value.sessions[0].activity.createdAt = 'legacy timestamp';
    value.sessions[0].activity.lastActivityAt = 'invalid';
    value.sessions[0].activity.lastReadAt = 'also invalid';

    expect(parseChatListResponse(value).sessions[0].activity).toEqual({
      createdAt: 'legacy timestamp',
      lastActivityAt: 'invalid',
      lastReadAt: 'also invalid',
    });
  });

  it('reads the order group only as one of its four strings', () => {
    for (const orderGroup of ['pinned', 'orphan', 'normal', 'archived']) {
      const value = response();
      Object.assign(value.sessions[0], {
        orderGroup,
        isPinned: orderGroup === 'pinned',
        isArchived: orderGroup === 'archived',
      });
      expect(parseChatListResponse(value)).toEqual(value);
    }
    for (const orderGroup of [['normal'], [['pinned']], { toString: () => 'normal' }, 'Normal', null]) {
      const value = response();
      value.sessions[0].orderGroup = orderGroup;
      expect(() => parseChatListResponse(value)).toThrow('sessions[0].orderGroup');
    }
  });

  it('rejects inconsistent totals, processing, membership, and selection', () => {
    expect(() => parseChatListResponse({ ...response(), total: 2 }))
      .toThrow('total does not match sessions');
    expect(() => parseChatListResponse({
      ...response(),
      sessions: [{ ...response().sessions[0], isProcessing: true }],
    })).toThrow('processing state');
    expect(() => parseChatListResponse({
      ...response(),
      sessions: [{ ...response().sessions[0], orderGroup: 'pinned', isPinned: false }],
    })).toThrow('isPinned');
    expect(() => parseChatListResponse({ ...response(), lastSelectedChatId: 'bad' }))
      .toThrow('lastSelectedChatId');
  });
});

describe('chat list workflow roster', () => {
  it('requires the workflow runs, the combined sidebar order and the runs availability', () => {
    for (const field of ['workflowRuns', 'sidebarOrder', 'workflowRunsAvailable']) {
      const missing = response();
      delete missing[field];
      expect(() => parseChatListResponse(missing)).toThrow(expect.objectContaining({ name: 'ChatListContractError' }));
      expect(() => parseChatListResponse(missing)).toThrow(field);
      for (const invalid of [null, {}, 'chat', 0]) {
        expect(() => parseChatListResponse({ ...response(), [field]: invalid })).toThrow(field);
      }
    }
  });

  it('rejects response fields outside the agreed chat list shape', () => {
    for (const field of ['revision', 'runIds', 'hasMoreTerminal', 'orders', 'workflowRevision']) {
      expect(() => parseChatListResponse({ ...response(), [field]: 1 })).toThrow(field);
    }
  });

  it('reads a chat-only list that reports workflow runs as unavailable', () => {
    const sessions = [session(CHAT_ID), session(CHAT_ID_2)];
    const value = chatList([], [CHAT_ID, CHAT_ID_2], sessions);
    value.workflowRunsAvailable = false;
    expect(parseChatListResponse(value)).toEqual(value);
    expect(parseChatListResponse(value).workflowRunsAvailable).toBe(false);
  });

  it('rejects unavailable workflow runs together with a listed run or a run in the order', () => {
    const unavailable = { ...chatList([RUN_ID], [CHAT_ID, RUN_ID]), workflowRunsAvailable: false };
    expect(() => parseChatListResponse(unavailable))
      .toThrow('workflowRunsAvailable is false but workflowRuns is not empty');
    expect(() => parseChatListResponse({ ...unavailable, workflowRuns: [] }))
      .toThrow('sidebarOrder names an ID');
  });

  it('reads archived and unplaced runs in one authoritative order with the chats', () => {
    for (const sidebarOrder of [
      [CHAT_ID, RUN_ID, CHAT_ID_2, RUN_ID_2],
      [CHAT_ID, CHAT_ID_2, RUN_ID, RUN_ID_2],
      [RUN_ID, CHAT_ID, RUN_ID_2, CHAT_ID_2],
    ]) {
      const value = chatList([RUN_ID, RUN_ID_2], sidebarOrder, [session(CHAT_ID), session(CHAT_ID_2)]);
      Object.assign(value.workflowRuns[1], { isArchived: true, status: 'completed' });
      expect(parseChatListResponse(value)).toEqual(value);
    }
    const legacy = chatList(['run-synthetic'], ['run-synthetic', CHAT_ID]);
    expect(parseChatListResponse(legacy)).toEqual(legacy);
  });

  it('rejects a repeated chat ID, a repeated run ID and a run ID that collides with a chat', () => {
    expect(() => parseChatListResponse(chatList([], [CHAT_ID, CHAT_ID], [session(CHAT_ID), session(CHAT_ID)])))
      .toThrow('sessions[1].id');
    expect(() => parseChatListResponse(chatList([RUN_ID, RUN_ID], [CHAT_ID, RUN_ID])))
      .toThrow('workflowRuns[1].runId');
    expect(() => parseChatListResponse(chatList([CHAT_ID], [CHAT_ID])))
      .toThrow('workflowRuns[0].runId');
  });

  it('rejects a sidebar order that leaves the roster, repeats an ID or changes the chat order', () => {
    const sessions = [session(CHAT_ID), session(CHAT_ID_2)];
    const cases = [
      [[CHAT_ID, 12, RUN_ID, RUN_ID_2], 'sidebarOrder[1]'],
      [[CHAT_ID, RUN_ID, RUN_ID_2, '1785337200123499'], 'sidebarOrder names an ID'],
      [[CHAT_ID, RUN_ID, RUN_ID, RUN_ID_2], 'sidebarOrder contains a duplicate ID'],
      [[CHAT_ID, RUN_ID], 'sidebarOrder is missing a session or workflow run'],
      [[RUN_ID, RUN_ID_2], 'sidebarOrder is missing a session or workflow run'],
      [[CHAT_ID_2, RUN_ID, CHAT_ID, RUN_ID_2], 'sidebarOrder does not preserve the session order'],
      [[RUN_ID, CHAT_ID_2, CHAT_ID, RUN_ID_2], 'sidebarOrder does not preserve the session order'],
    ];
    for (const [sidebarOrder, message] of cases) {
      expect(() => parseChatListResponse(chatList([RUN_ID, RUN_ID_2], sidebarOrder, sessions)))
        .toThrow(message);
    }
  });

  it('surfaces malformed run rows and links at their field', () => {
    const value = chatList([RUN_ID], [CHAT_ID, RUN_ID]);
    for (const [patch, field] of [
      [{ hasUnresolvedAttempts: undefined }, 'workflowRuns[0].hasUnresolvedAttempts'],
      [{ journalVersion: -1 }, 'workflowRuns[0].journalVersion'],
      [{ status: 'blocked' }, 'workflowRuns[0].status'],
      [{ bundleDigest: 'sha256:private' }, 'workflowRuns[0].bundleDigest'],
      [{ childChatIds: ['invalid'] }, 'workflowRuns[0].childChatIds[0]'],
      [{ childChatIds: ['1785337200123470'] }, 'workflowRuns[0].ownedChatIds'],
      [{ links: [{ operationId: 'run/1', attempt: 0, chatId: '1785337200123470', attemptCount: 1 }] },
        'workflowRuns[0].links[0].attempt'],
      [{ links: [{ operationId: 'run/1', attempt: 1, chatId: 'sim:sim/run:1', attemptCount: 1 }] },
        'workflowRuns[0].links[0].chatId'],
    ]) {
      expect(() => parseChatListResponse({ ...value, workflowRuns: [{ ...run(RUN_ID), ...patch }] }))
        .toThrow(`Invalid chat list response: ${field}`);
    }
  });

  it('accepts every registered run and its links beyond the old first page', () => {
    const runs = Array.from({ length: 300 }, (_, runIndex) => ({
      ...run(String(1785337200130000 + runIndex)),
      links: Array.from({ length: 4 }, (_, linkIndex) => ({
        operationId: `run/${runIndex}/${linkIndex}`,
        attempt: 1,
        chatId: String(1785337201000000 + runIndex * 10 + linkIndex),
        attemptCount: 1,
      })),
    }));
    const value = chatList(runs.map((entry) => entry.runId), [CHAT_ID, ...runs.map((entry) => entry.runId)]);
    value.workflowRuns = runs;
    const parsed = parseChatListResponse(value);
    expect(parsed.workflowRuns).toHaveLength(300);
    expect(parsed.workflowRuns.reduce((total, entry) => total + entry.links.length, 0)).toBe(1200);
    expect(parsed).toEqual(value);
  });
});
