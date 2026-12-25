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

async function showApproval(allowsSession: boolean, durationMs = 60_000) {
	const approval: PendingScriptApproval = {
		approvalId: 'synthetic-approval',
		allowsSession,
		expiresAt: new Date(Date.now() + durationMs).toISOString(),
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
	const { approval, session, snapshot } = await showApproval(false);
	vi.mocked(decideScriptApproval).mockResolvedValue({ ...snapshot, approval: null });
	const once = screen.getByRole('button', { name: 'Allow once' });
	expect(screen.queryByRole('button', { name: 'Allow for this session' })).toBeNull();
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

it('disables all decisions when the approval timer expires', async () => {
	vi.useFakeTimers();
	await showApproval(true, 1_000);
	const once = screen.getByRole('button', { name: 'Allow once' });
	const session = screen.getByRole('button', { name: 'Allow for this session' });
	const deny = screen.getByRole('button', { name: 'Deny' });
	await act(() => vi.advanceTimersByTimeAsync(999));
	for (const button of [once, session, deny]) expect(button).toHaveProperty('disabled', false);
	await act(() => vi.advanceTimersByTimeAsync(1));
	expect(screen.getByRole('alert').textContent).toBe('This approval has expired.');
	for (const button of [once, session, deny]) expect(button).toHaveProperty('disabled', true);
	expect(decideScriptApproval).not.toHaveBeenCalled();
});

it('reports a failed decision and does not resend the same approval', async () => {
	await showApproval(true);
	vi.mocked(decideScriptApproval).mockRejectedValue(new Error('Synthetic decision failure'));
	const once = screen.getByRole('button', { name: 'Allow once' });
	await fireEvent.click(once);
	expect((await screen.findByRole('alert')).textContent).toBe('Synthetic decision failure');
	expect(once).toHaveProperty('disabled', true);
	await fireEvent.click(once);
	expect(decideScriptApproval).toHaveBeenCalledOnce();
});
