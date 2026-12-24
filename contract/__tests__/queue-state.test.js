import { describe, expect, it } from 'bun:test';
import {
  emptyChatQueueState,
  parseChatQueueState,
} from '../queue-state.ts';

const BASE_QUEUE = {
  entries: [],
  steeringEntryId: null,
  recentlyDispatched: [],
  pause: null,
  reorderRevision: 0,
};

describe('queue state', () => {
  it('preserves only known pending steer outcomes on dispatch', () => {
    const dispatch = (steerOutcome) => ({
      ...BASE_QUEUE, recentlyDispatched: [{ entryId: 'entry', revision: 1, dispatchedAt: 'now', steerOutcome }],
    });
    for (const outcome of ['submitted', 'confirmed', 'not-sent', 'unknown']) {
      expect(parseChatQueueState(dispatch(outcome))).toEqual(dispatch(outcome));
    }
    for (const outcome of ['sent', null]) expect(parseChatQueueState(dispatch(outcome))).toBeNull();
  });

  it('initializes a zero reorder revision', () => {
    expect(emptyChatQueueState().reorderRevision).toBe(0);
    expect(emptyChatQueueState().steeringEntryId).toBeNull();
  });

  it('requires an explicit steering entry identity', () => {
    expect(parseChatQueueState({ ...BASE_QUEUE, steeringEntryId: 'entry-1' })?.steeringEntryId)
      .toBe('entry-1');
    const { steeringEntryId: _omitted, ...missing } = BASE_QUEUE;
    expect(parseChatQueueState(missing)).toBeNull();
    expect(parseChatQueueState({ ...BASE_QUEUE, steeringEntryId: '' })).toBeNull();
  });

  it('parses non-negative safe reorder revisions', () => {
    expect(parseChatQueueState(BASE_QUEUE)?.reorderRevision).toBe(0);
    expect(parseChatQueueState({ ...BASE_QUEUE, reorderRevision: 42 })?.reorderRevision).toBe(42);
  });

  it('rejects missing and malformed reorder revisions', () => {
    const { reorderRevision: _omitted, ...missing } = BASE_QUEUE;
    expect(parseChatQueueState(missing)).toBeNull();
    expect(parseChatQueueState({ ...BASE_QUEUE, reorderRevision: -1 })).toBeNull();
    expect(parseChatQueueState({ ...BASE_QUEUE, reorderRevision: 1.5 })).toBeNull();
    expect(parseChatQueueState({
      ...BASE_QUEUE,
      reorderRevision: Number.MAX_SAFE_INTEGER + 1,
    })).toBeNull();
  });

  it('requires each entry to say whether it starts a turn or steers the active one', () => {
    const at = '2026-07-22T00:00:00.000Z';
    const entry = { id: 'entry-1', content: 'guidance', attachments: [], revision: 1, createdAt: at, updatedAt: at };
    expect(parseChatQueueState({
      ...BASE_QUEUE,
      entries: [{ ...entry, kind: 'turn' }, { ...entry, id: 'entry-2', kind: 'steer' }],
    })?.entries.map((parsed) => parsed.kind)).toEqual(['turn', 'steer']);
    expect(parseChatQueueState({ ...BASE_QUEUE, entries: [entry] })).toBeNull();
    expect(parseChatQueueState({ ...BASE_QUEUE, entries: [{ ...entry, kind: 'later' }] })).toBeNull();
  });

  it('parses the owner a queued turn runs on and rejects a malformed one', () => {
    const at = '2026-07-22T00:00:00.000Z';
    const entry = { id: 'entry-1', content: 'later', kind: 'turn', attachments: [], revision: 1, createdAt: at, updatedAt: at };
    const owner = { agentId: 'codex', executorId: 'local', projectPath: '/synthetic', model: 'synthetic-model', modelProtocol: 'openai-compatible', permissionMode: 'default' };

    for (const model of [owner.model, '']) {
      const pinned = { ...owner, model };
      expect(parseChatQueueState({ ...BASE_QUEUE, entries: [{ ...entry, owner: pinned }] })?.entries[0].owner).toEqual(pinned);
    }
    for (const patch of [
      { executorId: null },
      { executorId: 'bogus' },
      { executorId: '' },
      { model: null },
      { modelEndpointId: 'endpoint' },
      { modelProtocol: 'invalid' },
      { permissionMode: 'any' },
    ]) {
      const invalid = { ...entry, owner: { ...owner, ...patch } };
      expect(parseChatQueueState({ ...BASE_QUEUE, entries: [invalid] })).toBeNull();
    }
  });

  it('correlates handoffs through both queue entries and recent dispatches', () => {
    const at = '2026-07-22T00:00:00.000Z';
    const receipt = { handoffMessageId: 'message-1' };
    const entry = { ...receipt, id: 'entry-1', content: 'later', kind: 'turn', attachments: [], revision: 1, createdAt: at, updatedAt: at };
    const dispatched = { ...receipt, entryId: entry.id, revision: 1, dispatchedAt: at };
    const parsed = parseChatQueueState({ ...BASE_QUEUE, entries: [entry], recentlyDispatched: [dispatched] });
    expect(parsed?.entries[0]).toEqual(entry);
    expect(parsed?.recentlyDispatched).toEqual([dispatched]);
    expect(parseChatQueueState({ ...BASE_QUEUE, entries: [{ ...entry, handoffMessageId: '' }] })).toBeNull();
    expect(parseChatQueueState({ ...BASE_QUEUE, recentlyDispatched: [{ ...dispatched, handoffMessageId: 12 }] })).toBeNull();
  });

  it('requires dispatched markers to retain the dispatched content revision', () => {
    const dispatchedAt = '2026-07-22T00:00:00.000Z';
    expect(parseChatQueueState({
      ...BASE_QUEUE,
      recentlyDispatched: [{ entryId: 'entry-1', revision: 3, dispatchedAt }],
    })?.recentlyDispatched).toEqual([{ entryId: 'entry-1', revision: 3, dispatchedAt }]);
    expect(parseChatQueueState({
      ...BASE_QUEUE,
      recentlyDispatched: [{ entryId: 'entry-1', dispatchedAt }],
    })).toBeNull();
  });
});
