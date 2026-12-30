import { act, cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import { afterEach, expect, it, vi } from 'vitest';
import type { ChatScriptPolicySnapshot, PendingScriptApproval } from '$shared/script-permissions';
import { decideScriptApproval } from '$lib/api/script-permissions';
import { ScriptPolicySession } from '$lib/chat/conversation/script-policy-session.svelte.js';
import { scriptPolicyFixture } from '../../../../../test/script-policy';
import ScriptApprovalRequest from '../ScriptApprovalRequest.svelte';

vi.mock('$lib/api/script-permissions', () => ({ decideScriptApproval: vi.fn() }));

const target = {
	chatId: '1700000000000001',
	transcriptViewId: 'synthetic-view',
	agentOwnershipEpoch: 'synthetic-epoch',
};

async function showApproval(allowsSession: boolean, automaticTurn = false) {
	const approval: PendingScriptApproval = {
		approvalId: 'synthetic-approval',
		allowsSession,
		automaticTurn,
		requestedAt: new Date().toISOString(),
		operation: { summary: 'Read a synthetic transcript', details: ['Synthetic target chat'] },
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
