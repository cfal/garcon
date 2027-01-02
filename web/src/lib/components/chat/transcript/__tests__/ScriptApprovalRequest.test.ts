import { act, cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import { afterEach, expect, it, vi } from 'vitest';
import type { ChatScriptPolicySnapshot, SnippetApproval, PendingScriptApproval } from '$shared/script-permissions';
import { decideScriptApproval } from '$lib/api/script-permissions';
import { ScriptPolicySession } from '$lib/chat/conversation/script-policy-session.svelte.js';
import { scriptPolicyFixture } from '../../../../../test/script-policy';
import ScriptApprovalRequest from '../ScriptApprovalRequest.svelte';

vi.mock('$lib/api/script-permissions', () => ({ decideScriptApproval: vi.fn() }));

const failDiff = vi.hoisted(() => vi.fn(() => false));
vi.mock('$lib/utils/lazy-renderer.js', async (original) => {
	const { lazyRenderer } = await original<typeof import('$lib/utils/lazy-renderer.js')>();
	return { lazyRenderer: (load: Parameters<typeof lazyRenderer>[0]) => {
		const render = lazyRenderer(load);
		return () => failDiff() ? Promise.reject(new Error('Unavailable')) : render();
	} };
});

const target = {
	chatId: '1700000000000001',
	transcriptViewId: 'synthetic-view',
	agentOwnershipEpoch: 'synthetic-epoch',
};

async function showApproval(allowsSession: boolean, automaticTurn = false, snippet?: SnippetApproval) {
	const approval: PendingScriptApproval = {
		approvalId: 'synthetic-approval',
		allowsSession,
		automaticTurn,
		requestedAt: new Date().toISOString(),
		operation: { snippet, summary: 'Read a synthetic transcript', details: ['Synthetic target chat'] },
	};
	const snapshot: ChatScriptPolicySnapshot = {
		...target,
		approval,
		policyRevision: 'synthetic-revision',
		chatScriptPermissions: 'executor',
		ceiling: scriptPolicyFixture('allow'),
		effective: scriptPolicyFixture({ read_chats: 'ask' }),
		sessionGrants: [],
		activities: [],
	};
	const session = new ScriptPolicySession(
		target,
		async () => snapshot,
		() => true,
	);
	await act(() => session.setConnected(true));
	render(ScriptApprovalRequest, { session, approval });
	return { approval, session, snapshot };
}

afterEach(() => {
	cleanup();
	vi.useRealTimers();
	vi.resetAllMocks();
});

it('sends the exact allow-once decision without exposing a session grant when forbidden', async () => {
	const { approval, session, snapshot } = await showApproval(false, true);
	vi.mocked(decideScriptApproval).mockResolvedValue({ ...snapshot, approval: null });
	const once = screen.getByRole('button', { name: 'Allow once' });
	expect(screen.queryByRole('button', { name: 'Allow for this session' })).toBeNull();
	expect(screen.getByText('Garcon treats this turn as automatic.')).toBeTruthy();
	expect(screen.getByText('Synthetic target chat')).toBeTruthy();
	expect(once).toHaveProperty('disabled', false);
	await fireEvent.click(once);
	expect(decideScriptApproval).toHaveBeenCalledExactlyOnceWith(
		{
			chatId: target.chatId,
			approvalId: approval.approvalId,
			decision: 'allow-once',
		},
		expect.any(AbortSignal),
	);
	expect(session.snapshot?.approval).toBeNull();
	expect(once).toHaveProperty('disabled', true);
});

it('shows the request time and keeps the decisions available hours later', async () => {
	vi.useFakeTimers();
	const { approval } = await showApproval(true);
	expect(screen.queryByText('Garcon treats this turn as automatic.')).toBeNull();
	await act(() => vi.advanceTimersByTimeAsync(12 * 3600_000));
	expect(document.querySelector('time')?.dateTime).toBe(approval.requestedAt);
	for (const button of screen.getAllByRole('button')) expect(button).toHaveProperty('disabled', false);
});

it('allows a new click after a failed decision and a fresh read', async () => {
	await showApproval(true);
	vi.mocked(decideScriptApproval).mockRejectedValue(new Error('Synthetic decision failure'));
	const once = screen.getByRole('button', { name: 'Allow once' });
	await fireEvent.click(once);
	expect((await screen.findByRole('alert')).textContent).toBe('Synthetic decision failure');
	expect(once).toHaveProperty('disabled', false);
	await fireEvent.click(once);
	expect(decideScriptApproval).toHaveBeenCalledTimes(2);
});

const entry: SnippetApproval = {
	kind: 'text', title: 'Review', alias: 'review', source: 'Review {{arguments}}',
	previousSource: null, defaultArguments: null, chats: 0, schedules: 0,
	automatic: 'off', filtered: false, removedGroups: [],
};

it('folds the full new text snippet and exposes hidden characters in every field', async () => {
	await showApproval(false, false, {
		...entry, title: 'Rev\u202Eiew', alias: 'rev\u200Biew', defaultArguments: 'a\u{E0061}b',
		source: 'One\n\tTwo\u2800\u115F\u3164\uFFA0\uFE0F\u00A0\u007F',
	});
	expect(screen.getByText('Create text snippet “Rev\\u202Eiew” (/s rev\\u200Biew)?')).toBeTruthy();
	expect(screen.getByText('Default arguments · a\\uDB40\\uDC61b')).toBeTruthy();
	expect(screen.getByText(/Automatic is off/)).toBeTruthy();
	const summary = screen.getByText('Text');
	expect(summary.closest('details')?.open).toBe(false);
	await fireEvent.click(summary);
	expect(document.querySelector('pre')?.textContent).toBe(
		'One\n\tTwo\\u2800\\u115F\\u3164\\uFFA0\\uFE0F\\u00A0\\u007F',
	);
	expect(screen.queryByText('Workflow source')).toBeNull();
	expect(screen.queryByText(/old version/)).toBeNull();
	expect(screen.queryByText('Allow for this session')).toBeNull();
});

it.each([
	'สรุปให้สั้น', 'हिन्दी में', 'שָׁלוֹם', 're\u0301sume\u0301', '要点　まとめ', String.raw`"\n".join(x) + "\d" + "C:\new"`,
])('shows visible text as it will be saved: %s', async (source) => {
	await showApproval(false, false, { ...entry, source });
	expect(document.querySelector('pre')?.textContent).toBe(source);
});

it.each([
	['a\\u200Bb', 'a\\\\u200Bb'], ['a\u200Bb', 'a\\u200Bb'], ['a\\\u200Bb', 'a\\\\\\u200Bb'], ['a\\\\u200Bb', 'a\\\\\\\\u200Bb'],
])('tells written and real hidden characters apart: %j', async (source, shown) => {
	await showApproval(false, false, { ...entry, source });
	expect(document.querySelector('pre')?.textContent).toBe(shown);
});

it('shows usage, automatic limits, removed groups and a hidden-only script change', async () => {
	await showApproval(false, false, {
		...entry, kind: 'script', previousSource: 'a\\u200Bb', source: 'a\u200Bb',
		chats: 3, schedules: 1, automatic: 'selected-projects', filtered: true, removedGroups: ['m\u202D'],
	});
	expect(screen.getByText('Update script snippet “Review” (/s review)?')).toBeTruthy();
	expect(screen.getByText(/Used by 3 chats and 1 schedule\./)).toBeTruthy();
	expect(screen.getByText(/with their own permissions/)).toBeTruthy();
	expect(screen.getByText(/selected projects, limited to certain agents or tags/)).toBeTruthy();
	expect(screen.getByText('Removes group “m\\u202D”.')).toBeTruthy();
	expect(screen.getByText('The old version is not kept.')).toBeTruthy();
	const diff = await screen.findByRole('group', { name: 'Proposed changes' }, { timeout: 5_000 });
	expect(diff.textContent).toContain('a\\\\u200Bb');
	expect(diff.textContent).toContain('a\\u200Bb');
});

it('shows both versions when the comparison cannot load', async () => {
	failDiff.mockReturnValueOnce(true);
	await showApproval(false, false, { ...entry, previousSource: 'Deleted line', source: 'Replacement' });
	expect(await screen.findByText('Deleted line')).toBeTruthy();
	expect(screen.getByText('Replacement')).toBeTruthy();
});

it('explains the next text delivery without claiming an immediate resend', async () => {
	await showApproval(false, false, { ...entry, alias: null, chats: 1, previousSource: 'Previous' });
	expect(screen.getByText('Update text snippet “Review”?')).toBeTruthy();
	expect(screen.getByText('Used by 1 chat. Chats get the new text when Garcon next sends this snippet.')).toBeTruthy();
	expect(screen.queryByText(/Automatic/)).toBeNull();
	const diff = await screen.findByRole('group', { name: 'Proposed changes' });
	const warning = screen.getByText('The old version is not kept.');
	expect(diff.compareDocumentPosition(warning) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
});
