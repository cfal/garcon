import { describe, expect, it, vi } from 'vitest';
import type { ChatScriptPolicySnapshot } from '$shared/script-permissions';
import { ScriptPolicySession } from '$lib/chat/conversation/script-policy-session.svelte.js';
import {
  scriptActivityStateFor,
  scriptCommandStatus,
  scriptGroupStatus,
  scriptPolicyTargetMatchesCurrent,
  scriptRequestViewIdForRow,
  type ScriptPolicyView,
} from '../script-command-status.js';

const VIEW = '3502b645-222b-49d2-ac39-1c91f9fb1174';
const TOOL_ID = `garcon-script:${VIEW}`;
const TARGET = {
  chatId: 'chat-1',
  transcriptViewId: VIEW,
  agentOwnershipEpoch: 'epoch-1',
};

function policy(overrides: Partial<ScriptPolicyView> = {}): ScriptPolicyView {
  return {
    target: TARGET,
    fresh: true,
    refreshing: false,
    snapshot: { activities: [] },
    ...overrides,
  };
}

describe('script command status', () => {
  it('derives the request view from a durable row id', () => {
    expect(scriptRequestViewIdForRow(`${VIEW}:4`)).toBe(VIEW);
    expect(scriptRequestViewIdForRow('optimistic:client-1')).toBe('optimistic');
    expect(scriptRequestViewIdForRow('no-separator')).toBeNull();
  });

  it('requires a fresh visible policy for the current chat, view and owner', () => {
    expect(scriptPolicyTargetMatchesCurrent(policy(), TARGET, true, 'chat-1', VIEW)).toBe(true);
    expect(scriptPolicyTargetMatchesCurrent(policy(), TARGET, false, 'chat-1', VIEW)).toBe(false);
    expect(scriptPolicyTargetMatchesCurrent(policy(), TARGET, true, 'chat-2', VIEW)).toBe(false);
    expect(scriptPolicyTargetMatchesCurrent(policy(), TARGET, true, 'chat-1', 'other-view')).toBe(false);
    expect(
      scriptPolicyTargetMatchesCurrent(
        policy({ target: { ...TARGET, transcriptViewId: 'old-view' } }),
        TARGET,
        true,
        'chat-1',
        VIEW,
      ),
    ).toBe(false);
    expect(
      scriptPolicyTargetMatchesCurrent(
        policy({ target: { ...TARGET, agentOwnershipEpoch: 'old-owner' } }),
        TARGET,
        true,
        'chat-1',
        VIEW,
      ),
    ).toBe(false);
    expect(scriptActivityStateFor(policy({ fresh: false, refreshing: true }), TARGET, true, 'chat-1', VIEW))
      .toEqual({ status: 'pending-refresh' });
    expect(scriptActivityStateFor(policy({ fresh: false, refreshing: false }), TARGET, true, 'chat-1', VIEW))
      .toEqual({ status: 'unavailable' });
    expect(
      scriptActivityStateFor(
        policy({ target: { ...TARGET, agentOwnershipEpoch: 'old-owner' } }),
        TARGET,
        true,
        'chat-1',
        VIEW,
      ),
    ).toEqual({ status: 'unavailable' });
    expect(scriptActivityStateFor(null, TARGET, true, 'chat-1', VIEW))
      .toEqual({ status: 'unavailable' });
    expect(scriptActivityStateFor(policy(), undefined, true, 'chat-1', VIEW))
      .toEqual({ status: 'unavailable' });
    expect(scriptActivityStateFor(policy(), TARGET, false, 'chat-1', VIEW))
      .toEqual({ status: 'unavailable' });
  });

  it('reports unavailable after an idle failed policy fetch and keeps terminal results authoritative', async () => {
    const read = Promise.withResolvers<ChatScriptPolicySnapshot>();
    const session = new ScriptPolicySession(TARGET, () => read.promise, () => true);
    session.setConnected(true);
    expect(session.refreshing).toBe(true);
    expect(scriptActivityStateFor(session, TARGET, true, 'chat-1', VIEW))
      .toEqual({ status: 'pending-refresh' });
    read.reject(new Error('Policy request failed'));
    await vi.waitFor(() => expect(session.loading).toBe(false));
    expect(session.fresh).toBe(false);
    expect(session.refreshing).toBe(false);
    expect(session.error).toBe('Policy request failed');
    const state = scriptActivityStateFor(session, TARGET, true, 'chat-1', VIEW);
    expect(state).toEqual({ status: 'unavailable' });
    const request = { toolId: TOOL_ID, requestViewId: VIEW, requestOrdinal: 4 };
    expect(scriptCommandStatus(state, request, null)).toEqual({ kind: 'unavailable' });
    const result = {
      type: 'garcon-script-result' as const,
      requestViewId: VIEW,
      requestOrdinal: 4,
      status: 'error' as const,
      returnKind: 'silent' as const,
      effectCount: 0,
    };
    expect(scriptCommandStatus(state, request, result)).toEqual({ kind: 'terminal', result });
    expect(scriptGroupStatus(state, [
      { ...request, result, updates: [] },
      { ...request, toolId: 'garcon-script:other', result: null, updates: [] },
    ])).toEqual({
      waiting: false,
      running: false,
      error: true,
      unknown: false,
      pendingRefresh: false,
      unavailable: true,
    });
  });

  it('matches activity by tool id, request view and request ordinal', () => {
    const state = {
      status: 'fresh' as const,
      activities: [
        { requestViewId: VIEW, requestOrdinal: 4, toolId: TOOL_ID, phase: 'waiting' as const },
      ],
    };
    const request = { toolId: TOOL_ID, requestViewId: VIEW, requestOrdinal: 4 };
    expect(scriptCommandStatus(state, request, null)).toEqual({ kind: 'active', phase: 'waiting' });
    expect(scriptCommandStatus(state, { ...request, requestViewId: 'old-view' }, null))
      .toEqual({ kind: 'unavailable' });
    expect(scriptCommandStatus(state, { ...request, requestOrdinal: 5 }, null))
      .toEqual({ kind: 'unavailable' });
    expect(scriptCommandStatus(state, { ...request, toolId: 'garcon-script:other' }, null))
      .toEqual({ kind: 'unavailable' });
  });

  it('lets a terminal result win over matching activity for that member only', () => {
    const state = {
      status: 'fresh' as const,
      activities: [
        { requestViewId: VIEW, requestOrdinal: 4, toolId: TOOL_ID, phase: 'waiting' as const },
      ],
    };
    const result = {
      type: 'garcon-script-result' as const,
      requestViewId: VIEW,
      requestOrdinal: 4,
      status: 'error' as const,
      returnKind: 'silent' as const,
      effectCount: 0,
    };
    const status = scriptGroupStatus(state, [
      { toolId: TOOL_ID, requestViewId: VIEW, requestOrdinal: 4, result, updates: [] },
    ]);
    expect(status).toEqual({
      waiting: false,
      running: false,
      error: true,
      unknown: false,
      pendingRefresh: false,
      unavailable: false,
    });
  });
});
