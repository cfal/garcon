import { render, screen } from '@testing-library/svelte';
import { describe, expect, it } from 'vitest';
import {
  GarconScriptToolUseMessage,
  GarconScriptUpdateMessage,
  ToolResultMessage,
} from '$shared/chat-types';
import type { ScriptActivity, ScriptActivityPhase } from '$shared/script-permissions';
import { buildConversationFeedRenderModel } from '$lib/chat/transcript/conversation-feed-items.js';
import type { ChatDisplayRow } from '$lib/chat/transcript/active-transcript-state.svelte.js';
import ConversationToolGroupRow from '../ConversationToolGroupRow.svelte';
import type { ToolGroupVirtualFeedItem } from '../conversation-feed-virtual-items.js';
import type { ScriptActivityState } from '../script-command-status.js';

const TS = '2026-08-03T00:00:00.000Z';
const VIEW = '3502b645-222b-49d2-ac39-1c91f9fb1174';
const TOOL_ID = `garcon-script:${VIEW}`;

function activity(phase: ScriptActivityPhase, overrides: Partial<ScriptActivity> = {}): ScriptActivity {
  return { requestViewId: VIEW, requestOrdinal: 1, toolId: TOOL_ID, phase, ...overrides };
}

function fresh(activities: ScriptActivity[]): ScriptActivityState {
  return { status: 'fresh', activities };
}

function renderGroup(
  script: GarconScriptToolUseMessage,
  extra: ChatDisplayRow[] = [],
  state: ScriptActivityState = fresh([]),
) {
  const rows: ChatDisplayRow[] = [
    { kind: 'message', id: `${VIEW}:1`, ordinal: 1, message: script },
    ...extra,
  ];
  const renderModel = buildConversationFeedRenderModel(rows, undefined, { chatId: 'chat-1', transcriptViewId: VIEW });
  const member = renderModel.items.find((item) => item.kind === 'message' && item.id === `${VIEW}:1`);
  if (!member) throw new Error('Expected script member');
  const item: ToolGroupVirtualFeedItem = {
    kind: 'tool-group',
    key: 'group',
    anchorId: 'group',
    members: [{
      kind: 'transcript',
      key: 'member',
      item: { ...member, index: 0 },
      spacingAfter: 'none',
    }],
    expanded: false,
    spacingAfter: 'transcript',
  };
  render(ConversationToolGroupRow, {
    item,
    onToggle: () => {},
    renderModel,
    scriptActivityState: state,
  });
  return renderModel;
}

describe('ConversationToolGroupRow Garcon Script status', () => {
  const script = () => new GarconScriptToolUseMessage(TS, TOOL_ID, { code: 'return 1' }, 'ordinary');

  it('shows the combined command copy and waiting or running activity', () => {
    renderGroup(script(), [], fresh([activity('waiting')]));
    expect(screen.getByText('Execute garcon-script')).toBeTruthy();
    expect(screen.getByText('Waiting for approval')).toBeTruthy();
  });

  it('shows a running indicator for queued or running activity', () => {
    renderGroup(script(), [], fresh([activity('running')]));
    expect(screen.getByText('Running')).toBeTruthy();
  });

  it('shows error and unknown indicators from paired results and updates', () => {
    const failed = new ToolResultMessage(TS, TOOL_ID, {
      type: 'garcon-script-result', requestViewId: VIEW, requestOrdinal: 1,
      status: 'error', returnKind: 'silent', effectCount: 0, code: 'SYNTAX',
    }, true);
    renderGroup(script(), [{ kind: 'message', id: `${VIEW}:2`, ordinal: 2, message: failed }]);
    expect(screen.getByText('Script failed')).toBeTruthy();
    const update = new GarconScriptUpdateMessage(
      TS, TOOL_ID, 'watch:0', 'watch', 'unknown', 1, VIEW, 1,
    );
    renderGroup(script(), [{ kind: 'message', id: `${VIEW}:2`, ordinal: 2, message: update }]);
    expect(screen.getByText('Script outcome unknown')).toBeTruthy();
  });

  it('lets a terminal result win over stale running or waiting activity', () => {
    const failed = new ToolResultMessage(TS, TOOL_ID, {
      type: 'garcon-script-result', requestViewId: VIEW, requestOrdinal: 1,
      status: 'error', returnKind: 'silent', effectCount: 0, code: 'SYNTAX',
    }, true);
    renderGroup(
      script(),
      [{ kind: 'message', id: `${VIEW}:2`, ordinal: 2, message: failed }],
      fresh([activity('waiting'), activity('running', { requestOrdinal: 2 })]),
    );
    expect(screen.getByText('Script failed')).toBeTruthy();
    expect(screen.queryByText('Waiting for approval')).toBeNull();
    expect(screen.queryByText('Running')).toBeNull();
    expect(screen.queryByText('Status unavailable')).toBeNull();
    expect(screen.getByRole('status').textContent).toContain('Script failed');
    expect(screen.getByRole('status').textContent).not.toContain('Running');
    expect(screen.getByRole('status').textContent).not.toContain('Waiting for approval');
  });

  it('does not apply activity from another request view or ordinal', () => {
    renderGroup(
      script(),
      [],
      fresh([
        activity('waiting', { requestViewId: '11111111-1111-4111-8111-111111111111' }),
        activity('running', { requestOrdinal: 2 }),
      ]),
    );
    expect(screen.queryByText('Waiting for approval')).toBeNull();
    expect(screen.queryByText('Running')).toBeNull();
    expect(screen.getByText('Status unavailable')).toBeTruthy();
  });

  it('shows pending refresh instead of running when the policy snapshot is not fresh', () => {
    renderGroup(script(), [], { status: 'pending-refresh' });
    expect(screen.getByText('Checking status')).toBeTruthy();
    expect(screen.queryByText('Running')).toBeNull();
    expect(screen.queryByText('Status unavailable')).toBeNull();
  });

  it('shows unavailable when no current activity or result exists', () => {
    renderGroup(script(), [], fresh([]));
    expect(screen.getByText('Status unavailable')).toBeTruthy();
    expect(screen.queryByText('Running')).toBeNull();
  });

  it('announces status changes without repeating the script source', () => {
    const source = 'return "secret-source-token"';
    renderGroup(
      new GarconScriptToolUseMessage(TS, TOOL_ID, { code: source }, 'ordinary'),
      [],
      fresh([activity('waiting')]),
    );
    const status = screen.getByRole('status');
    expect(status.textContent).toContain('Waiting for approval');
    expect(status.textContent).not.toContain(source);
    expect(status.textContent).not.toContain('secret-source-token');
  });
});
