import { fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { SvelteMap } from 'svelte/reactivity';
import { describe, expect, it, vi } from 'vitest';
import { parseGarconScriptResultContent, type ScriptEffect, GarconScriptToolUseMessage, ToolResultMessage } from '$shared/chat-types';
import { buildConversationFeedRenderModel } from '$lib/chat/transcript/conversation-feed-items.js';
import { ConversationFeedItemState } from '../../transcript/conversation-feed-item-state.svelte.js';
import ConversationToolGroupRow from '../../transcript/ConversationToolGroupRow.svelte';
import ChatToolEventRenderer from '../ChatToolEventRenderer.svelte';
import GarconScriptResultRow from '../../transcript/rows/GarconScriptResultRow.svelte';
import GarconScriptResultSummary from '../../transcript/rows/GarconScriptResultSummary.svelte';

const workflowWorkspace = vi.hoisted(() => vi.fn());

vi.mock('$lib/context', async (original) => ({
  ...await original<typeof import('$lib/context')>(),
  getAppShell: () => ({}),
  getChatSessions: () => ({ workflowRuns: [] }),
  getPreambles: () => ({ snapshot: null, loadInBackground: async () => {} }),
  getScheduledPrompts: () => ({ prompts: [], watchDetails: () => () => {} }),
  getWorkflowWorkspace: () => workflowWorkspace() ?? ({ runs: {}, saveHeads: { get: () => null, observe: () => () => {} } }),
  getWorkspaceCoordinator: () => ({}),
}));

const VIEW = '3502b645-222b-49d2-ac39-1c91f9fb1174';
const OTHER_VIEW = '99999999-222b-49d2-ac39-1c91f9fb1174';
const content = {
  type: 'garcon-script-result' as const,
  requestViewId: VIEW,
  requestOrdinal: 4,
  status: 'error' as const,
  returnKind: 'silent' as const,
  effectCount: 1,
  code: 'SYNTAX',
  line: 2,
  denialCause: 'rule' as const,
  executorId: 'remote-1',
};

describe('GarconScriptResultRow', () => {
  it('offers Load request for an orphan result and reports true source unavailability', async () => {
    const onLoadRequest = vi.fn().mockResolvedValue('unavailable');
    render(GarconScriptResultRow, { content, renderedViewId: VIEW, onLoadRequest });
    const button = screen.getByRole('button', { name: 'Load request' });
    await fireEvent.click(button);
    expect(onLoadRequest).toHaveBeenCalledOnce();
    await waitFor(() => expect(screen.getByText('Script source unavailable')).toBeTruthy());
    expect(screen.queryByText('Request is more than five pages back.')).toBeNull();
    expect(screen.getByText('Script failed')).toBeTruthy();
    expect(screen.getByText('A script permission rule denied this operation.')).toBeTruthy();
  });

  it('shows source unavailable without Load request when the rendered view differs from the request view', () => {
    const onLoadRequest = vi.fn().mockResolvedValue('loaded');
    render(GarconScriptResultRow, { content, renderedViewId: OTHER_VIEW, onLoadRequest });
    expect(screen.getByText('Script source unavailable')).toBeTruthy();
    expect(screen.queryByRole('button', { name: 'Load request' })).toBeNull();
    expect(onLoadRequest).not.toHaveBeenCalled();
  });

  it('shows source unavailable without Load request when the rendered view is unknown', () => {
    const onLoadRequest = vi.fn().mockResolvedValue('loaded');
    render(GarconScriptResultRow, { content, renderedViewId: null, onLoadRequest });
    expect(screen.getByText('Script source unavailable')).toBeTruthy();
    expect(screen.queryByRole('button', { name: 'Load request' })).toBeNull();
    expect(onLoadRequest).not.toHaveBeenCalled();
  });

  it('shows the five-page cap notice without claiming source unavailability', async () => {
    const onLoadRequest = vi.fn().mockResolvedValue('cap-reached');
    render(GarconScriptResultRow, { content, renderedViewId: VIEW, onLoadRequest });
    await fireEvent.click(screen.getByRole('button', { name: 'Load request' }));
    await waitFor(() =>
      expect(screen.getByText('Request is more than five pages back.')).toBeTruthy());
    expect(screen.queryByText('Script source unavailable')).toBeNull();
  });

  it('merges the loaded request without showing an unavailable notice', async () => {
    const onLoadRequest = vi.fn().mockResolvedValue('loaded');
    render(GarconScriptResultRow, { content, renderedViewId: VIEW, onLoadRequest });
    await fireEvent.click(screen.getByRole('button', { name: 'Load request' }));
    await waitFor(() => expect(onLoadRequest).toHaveBeenCalledOnce());
    expect(screen.queryByText('Script source unavailable')).toBeNull();
  });

  it.each(['cancelled', 'view-changed', 'failed'] as const)(
    'keeps Load request retryable without unavailability on %s',
    async (status) => {
      const onLoadRequest = vi.fn()
        .mockResolvedValueOnce(status)
        .mockResolvedValueOnce('loaded');
      render(GarconScriptResultRow, { content, renderedViewId: VIEW, onLoadRequest });
      await fireEvent.click(screen.getByRole('button', { name: 'Load request' }));
      await waitFor(() => expect(onLoadRequest).toHaveBeenCalledTimes(1));
      await waitFor(() =>
        expect(screen.getByRole('button', { name: 'Load request' }).hasAttribute('disabled')).toBe(false));
      expect(screen.queryByText('Script source unavailable')).toBeNull();
      expect(screen.queryByText('Request is more than five pages back.')).toBeNull();
      await fireEvent.click(screen.getByRole('button', { name: 'Load request' }));
      await waitFor(() => expect(onLoadRequest).toHaveBeenCalledTimes(2));
      expect(screen.queryByText('Script source unavailable')).toBeNull();
    },
  );

  it('keeps Load request retryable after an unexpected load rejection', async () => {
    const onLoadRequest = vi.fn()
      .mockRejectedValueOnce(new Error('Synthetic load failure'))
      .mockResolvedValueOnce('loaded');
    render(GarconScriptResultRow, { content, renderedViewId: VIEW, onLoadRequest });
    await fireEvent.click(screen.getByRole('button', { name: 'Load request' }));
    await waitFor(() => expect(onLoadRequest).toHaveBeenCalledTimes(1));
    await waitFor(() =>
      expect(screen.getByRole('button', { name: 'Load request' }).hasAttribute('disabled')).toBe(false));
    expect(screen.queryByText('Script source unavailable')).toBeNull();
    await fireEvent.click(screen.getByRole('button', { name: 'Load request' }));
    await waitFor(() => expect(onLoadRequest).toHaveBeenCalledTimes(2));
  });

  it.each([
    ['executor-limit', 'The target is outside the permitted scope.'],
    ['turn-profile', "This turn does not permit the operation."],
    ['rule', 'A script permission rule denied this operation.'],
  ] as const)('renders the %s denial cause in plain language', (denialCause, text) => {
    render(GarconScriptResultSummary, { content: { ...content, denialCause } });
    expect(screen.getByText(text)).toBeTruthy();
  });

  it.each([
    ['turn-profile', 'Check which operations were available in that turn.'],
    ['rule', "The chat's Script choice, executor rules or launch limits block this operation."],
  ] as const)('explains the %s denial without private navigation', (denialCause, guidance) => {
    const { container } = render(GarconScriptResultSummary, { content: { ...content, denialCause } });
    const element = container.querySelector(`[data-script-denial-guidance="${denialCause}"]`);
    expect(element?.textContent).toBe(guidance);
    expect(container.querySelector('[data-script-denial-action]')).toBeNull();
  });

  it('leaves executor denial navigation absent without private context', () => {
    const { container } = render(GarconScriptResultSummary, {
      content: { ...content, denialCause: 'executor-limit' },
    });
    expect(container.querySelector('[data-script-denial-guidance]')).toBeNull();
    expect(container.querySelector('[data-script-denial-action]')).toBeNull();
  });

  it('renders historical success with neutral wording instead of a live return kind', () => {
    const { container } = render(GarconScriptResultSummary, {
      content: {
        type: 'garcon-script-result',
        requestViewId: VIEW,
        requestOrdinal: 4,
        status: 'ok',
        returnKind: 'historical',
        effectCount: 0,
      },
    });
    expect(container.querySelector('[data-script-result-status]')?.textContent).toBe('Completed');
    expect(container.textContent).not.toContain('No return value');
    expect(container.textContent).not.toContain('Ran silently');
  });

  it.each([0, 64])('shows %i effects even on failure', (effectCount) => {
    const { container } = render(GarconScriptResultSummary, {
      content: {
        type: 'garcon-script-result',
        requestViewId: VIEW,
        requestOrdinal: 4,
        status: 'error',
        returnKind: 'silent',
        effectCount,
      },
    });
    expect(container.querySelector('[data-script-effects]')?.textContent).toBe(`Recorded effects: ${effectCount}`);
  });
});

describe('Script receipts', () => {
  const toolId = `garcon-script:${VIEW}`;
  const chatId = '1785792000000000';
  const other = '1785792000000001';

  it('keeps distinct failures and the matching activity visible together, with success quiet', () => {
    const renderModel = buildConversationFeedRenderModel([1, 2, 3, 4].map(ordinal => ({
      kind: 'message', id: `${VIEW}:${ordinal}`, ordinal,
      message: new GarconScriptToolUseMessage('', toolId, { code: 'return' }, 'ordinary'),
    })));
    for (const [ordinal, code] of [[1, 'SYNTAX'], [2, 'USER_DENIED'], [3, null]] as const) {
      renderModel.toolResultByUseRowId.set(`${VIEW}:${ordinal}`, new ToolResultMessage('', toolId, {
        type: 'garcon-script-result', requestViewId: VIEW, requestOrdinal: ordinal,
        returnKind: 'silent', effectCount: 0, ...(code ? { status: 'error', code } : { status: 'ok' }),
      }, !!code));
    }
    render(ConversationToolGroupRow, {
      item: {
        kind: 'tool-group', key: 'group', anchorId: 'group', expanded: false, spacingAfter: 'none',
        members: renderModel.items.map(item => ({ kind: 'transcript', item, key: item.id, spacingAfter: 'none' } as const)),
      },
      renderModel, onToggle: vi.fn(),
      scriptActivityState: { status: 'fresh', activities: [
        { toolId, requestOrdinal: 4, requestViewId: OTHER_VIEW, phase: 'running' },
        { toolId, requestOrdinal: 4, requestViewId: VIEW, phase: 'waiting' },
      ] },
    });
    const group = screen.getByRole('button').textContent;
    expect(group).toContain('Script failed');
    expect(group).toContain('Denied');
    expect(group).toContain('Waiting for approval');
    expect(group).not.toMatch(/Running|Ran silently/);
  });

  it('labels a denied operation consistently when opened', () => {
    render(GarconScriptResultSummary, { content: { ...content, code: 'PERMISSION_DENIED' } });
    expect(screen.getByText('Denied')).toBeTruthy();
    expect(screen.getByText('A script permission rule denied this operation.')).toBeTruthy();
  });

  it('shows ten effects until expanded and distinguishes updates from closing a ticket', async () => {
    const receipt = { storeId: VIEW, ticketId: 'G-12', revision: 3, status: 'closed' as const, collectionRevision: 4 };
    const effects = Array.from({ length: 64 }, (_, callIndex) => ({
      kind: 'ticket_write' as const, callIndex, status: 'accepted' as const, receipt,
      operation: callIndex === 63 ? 'tickets.close' : 'tickets.update',
    }));
    const { container } = render(GarconScriptResultSummary, {
      content: { ...content, status: 'ok', effectCount: effects.length, effects, code: undefined, line: undefined, denialCause: undefined },
    });
    expect(container.querySelectorAll('li')).toHaveLength(10);
    expect(container.textContent).not.toMatch(/Ran silently|Recorded effects|Set ticket G-12 to closed/);
    expect(container.textContent).toContain('Updated ticket');
    const toggle = screen.getByRole('button', { name: 'Show all 64' });
    toggle.focus();
    await fireEvent.click(toggle);
    expect(container.querySelectorAll('li')).toHaveLength(64);
    expect(container.querySelector('li:last-child')?.textContent?.trim()).toBe('Set ticket G-12 to closed');
    expect(screen.getByRole('button', { name: 'Show less' })).toBe(toggle);
    expect(document.activeElement).toBe(toggle);
    await fireEvent.click(toggle);
    expect(container.querySelectorAll('li')).toHaveLength(10);
  });

  function unknownResult(effects: ScriptEffect[], message?: string) {
    const parsed = parseGarconScriptResultContent({
      type: content.type, requestViewId: VIEW, requestOrdinal: 4, status: 'unknown',
      returnKind: 'none', effects, effectCount: effects.length, ...(message && { message }),
    });
    if (!parsed) throw new Error('Invalid unknown result fixture');
    return parsed;
  }

  it('keeps the warning when every recorded action was accepted', () => {
    const { container } = render(GarconScriptResultSummary, {
      content: unknownResult([{ kind: 'workspace', operation: 'add_row', callIndex: 0, status: 'accepted' }]),
    });
    expect(container.textContent).toContain('Effects may have happened.');
  });

  it('uses the ID when a chat title contains only invisible characters', () => {
    const { container } = render(GarconScriptResultSummary, {
      content: unknownResult([{ kind: 'stop_chat', chatId, callIndex: 0, status: 'unknown' }]),
      resolveChatReference: () => ({ title: '\u200C\u200D\u200B', isCurrent: false }),
    });
    expect(container.querySelector('a')?.textContent).toBe(chatId);
    expect(container.querySelector('a')?.title).toBe(chatId);
    expect(container.textContent).not.toContain('Effects may have happened.');
  });

  it('puts the result before deletion and ticket actions', () => {
    const { container } = render(GarconScriptResultSummary, {
      content: unknownResult([
        { kind: 'workspace', operation: 'delete_schedule', targetId: 'morning', callIndex: 0, status: 'rejected' },
        { kind: 'workspace', operation: 'delete_saved_workflow', targetId: 'release', callIndex: 1, status: 'unknown' },
        { kind: 'ticket_write', operation: 'tickets.close', callIndex: 2, status: 'rejected' },
      ]),
    });
    expect(Array.from(container.querySelectorAll('li'), item => item.textContent?.trim())).toEqual([
      'Rejected · Deleted schedule morning',
      'Outcome unknown · Deleted workflow release',
      'Rejected · Set ticket to closed',
    ]);
  });

  it('marks an uncertain delivery next to its recipient', () => {
    const { container } = render(GarconScriptResultSummary, {
      content: unknownResult([{ kind: 'send_message', callIndex: 0, status: 'unknown',
        recipients: [{ chatId, status: 'unknown', reason: 'timeout' }] }]),
    });
    expect(container.textContent).toContain('Outcome unknown · Sent a message to');
  });

  it('warns before expanding uncertain actions and preserves readable error text', async () => {
    const effects = Array.from({ length: 11 }, (_, callIndex) => ({
      kind: 'workspace' as const, operation: 'delete_schedule', callIndex,
      status: callIndex === 10 ? 'unknown' as const : 'accepted' as const, targetId: String(callIndex),
    }));
    const message = 'ไทย　हिन्दी 👩‍💻\n\tC:\\release';
    const { container } = render(GarconScriptResultSummary, {
      singleToolHeader: true,
      content: unknownResult(effects, message),
    });
    expect(container.textContent).toContain(message);
    expect(container.querySelector('[data-script-result-status]')).toBeNull();
    expect(container.textContent).toContain('Effects may have happened.');
    await fireEvent.click(screen.getByRole('button', { name: 'Show all 11' }));
    expect(container.textContent).not.toContain('Effects may have happened.');
    expect(container.textContent).toContain('Outcome unknown · Deleted schedule 10');
  });

  it('resolves a saved workflow name when the account becomes available', async () => {
    const state = new SvelteMap<string, string>();
    const observe = vi.fn((id: string) => {
      state.set(id, 'Release checks');
      return () => state.delete(id);
    });
    workflowWorkspace.mockReturnValueOnce({
      runs: {},
      get ownerReady() { return state.has('account'); },
      saveHeads: { get: (id: string) => ({ name: state.get(id) }), observe },
    });
    render(GarconScriptResultSummary, {
      content: unknownResult([{ kind: 'workspace', operation: 'update_saved_workflow',
        targetId: 'release', status: 'unknown', callIndex: 0 }]),
    });
    expect(screen.getByRole('button', { name: 'release' })).toBeTruthy();
    expect(observe).not.toHaveBeenCalled();
    state.set('account', 'ready');
    expect(await screen.findByRole('button', { name: 'Release checks' })).toBeTruthy();
  });

  it('keeps an unnamed saved workflow clickable and marks invisible ID characters', () => {
    const { container } = render(GarconScriptResultSummary, {
      content: unknownResult([{ kind: 'workspace', operation: 'update_saved_workflow',
        targetId: 'release\u202E', status: 'unknown', callIndex: 0 }]),
    });
    const button = container.querySelector('button');
    expect(button?.title).toBe('release\\u202E');
    expect(button?.textContent).toBe(button?.title);
  });

  it('restores code and all actions when a virtualized row returns', async () => {
    const disclosureState = new ConversationFeedItemState().disclosurePort('script');
    const effects = Array.from({ length: 11 }, (_, callIndex) => ({
      kind: 'workspace', operation: 'add_row', status: 'accepted', callIndex,
    }));
    const mount = () => render(ChatToolEventRenderer, {
      mode: 'input', disclosureState,
      toolMessage: new GarconScriptToolUseMessage('', toolId, { code: '# long\n'.repeat(12) }, 'ordinary'),
      toolResult: { content: { ...content, effects, effectCount: effects.length } },
    });
    const first = mount();
    expect(first.container.querySelector('details .code-highlight')).toBeNull();
    await fireEvent.click(first.container.querySelector('summary')!);
    await waitFor(() => expect(first.container.querySelector('details .code-highlight')).toBeTruthy());
    await fireEvent.click(screen.getByRole('button', { name: 'Show all 11' }));
    first.unmount();
    const second = mount();
    expect(second.container.querySelector('details')?.open).toBe(true);
    expect(screen.getByRole('button', { name: 'Show less' })).toBeTruthy();
  });

  it('folds long code while showing escaped errors, partial delivery, missing targets and links', () => {
    const effects = [
      { kind: 'start_chat', chatId, turnId: 'turn' },
      { kind: 'send_message', status: 'partial', recipients: [
        { chatId, status: 'delivered' }, { chatId: other, status: 'rejected', reason: 'blocked' },
      ] },
      { kind: 'workspace', operation: 'create_schedule', targetId: 'missing' },
      { kind: 'workspace', operation: 'start_child_workflow', runId: other },
      { kind: 'ticket_write', operation: 'tickets.create', receipt: {
        storeId: VIEW, ticketId: 'G-12', revision: 1, status: 'open', collectionRevision: 2,
      } },
    ].map((effect, callIndex) => ({ callIndex, status: 'accepted', ...effect }));
    const { container } = render(ChatToolEventRenderer, {
      mode: 'input',
      toolMessage: new GarconScriptToolUseMessage('', toolId, { code: '# test\n'.repeat(20) }, 'ordinary'),
      resolveChatReference: id => id === chatId ? { title: 'Audit\u202E👩‍💻', isCurrent: false } : null,
      toolResult: { content: {
        ...content, message: 'Blocked\u202E\u200B', effects, effectCount: effects.length,
      } },
    });
    expect(container.querySelector('details')?.open).toBe(false);
    expect(container.textContent).toContain('Blocked\\u202E\\u200B');
    expect(container.textContent).toContain('Rejected · Sent a message to');
    expect(container.textContent).toContain('Created ticket');
    expect(container.textContent).toContain('Created schedule');
    expect(container.querySelector('[data-script-result-status]')?.textContent).toBe('Script failed');
    expect(container.textContent).toContain('Audit\\u202E👩‍💻');
    expect(container.querySelector('[data-script-effects]')).toBeNull();
    expect(container.textContent).not.toContain(chatId);
    expect(container.querySelector('a')?.title).toContain(chatId);
    expect(container.textContent).toContain('missing');
    expect(container.querySelector(`a[href$="/chat/${chatId}"]`)?.textContent).toContain('Audit');
    expect(container.querySelector(`a[href$="/chat/${other}"]`)).toBeNull();
    expect(container.querySelector(`a[href*="workflowRun=${other}"]`)).toBeTruthy();
    expect(container.querySelector('a[href*="ticket=G-12"]')).toBeTruthy();
  });
});
