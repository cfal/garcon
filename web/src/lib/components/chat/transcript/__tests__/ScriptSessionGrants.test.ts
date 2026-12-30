import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { tick } from 'svelte';
import { afterEach, afterAll, beforeAll, expect, it, vi } from 'vitest';
import { getChatScriptPolicy, revokeScriptGrant } from '$lib/api/script-permissions';
import type { ChatScriptPolicySnapshot } from '$shared/script-permissions';
import { scriptPolicyFixture } from '../../../../../test/script-policy';
import { installResizeObserverHarness } from '$lib/components/shared/__tests__/resize-observer-harness.js';
import * as virtualItems from '../conversation-feed-virtual-items.js';
import ConversationFeedTestHost from './ConversationFeedTestHost.svelte';

vi.mock('$lib/api/script-permissions', () => ({
	getChatScriptPolicy: vi.fn(),
	revokeScriptGrant: vi.fn(),
}));
const target = {
	chatId: 'chat-1',
	transcriptViewId: 'generation-1',
	agentOwnershipEpoch: 'epoch-1',
};
const grant = {
	grantId: 'grant-1',
	operation: { summary: 'Start a child', details: ['Synthetic project'] },
};
const snapshot: ChatScriptPolicySnapshot = {
	...target,
	policyRevision: 'revision-1',
	chatScriptPermissions: 'executor',
	ceiling: scriptPolicyFixture('allow'),
	effective: scriptPolicyFixture('allow'),
	sessionGrants: [grant],
	activities: [],
	approval: null,
};
const read = vi.mocked(getChatScriptPolicy);
const revoke = vi.mocked(revokeScriptGrant);
let restore: () => void;
beforeAll(() => {
	restore = installResizeObserverHarness();
});
afterAll(() => restore());
afterEach(() => {
	cleanup();
	vi.resetAllMocks();
	vi.restoreAllMocks();
});
function show() {
	return render(ConversationFeedTestHost, {
		scriptPolicyTarget: target,
		transcriptScenario: 'thinking-disclosure',
	});
}
it('uses the existing feed snapshot and removes the control after the last revocation', async () => {
	read.mockResolvedValue(snapshot);
	revoke.mockResolvedValue({ ...snapshot, sessionGrants: [] });
	show();
	const trigger = await screen.findByRole('button', { name: 'Session approvals (1)' });
	trigger.focus();
	await fireEvent.click(trigger);
	expect(await screen.findByText('Synthetic project')).toBeTruthy();
	const button = screen.getByRole('button', { name: 'Revoke Start a child' });
	button.focus();
	const buildFeed = vi.spyOn(virtualItems, 'buildConversationVirtualFeedModel');
	await fireEvent.click(button);
	expect(revoke).toHaveBeenCalledExactlyOnceWith(
		{ chatId: target.chatId, grantId: grant.grantId },
		expect.any(AbortSignal),
	);
	await waitFor(() =>
		expect(screen.queryByRole('button', { name: /Session approvals/ })).toBeNull(),
	);
	expect(screen.queryByText('Synthetic project')).toBeNull();
	expect(document.activeElement?.hasAttribute('data-chat-scroll-viewport')).toBe(true);
	expect(read).toHaveBeenCalledOnce();
	expect(buildFeed).not.toHaveBeenCalled();
});
it('supports closing with Escape and revoking just one of several grants', async () => {
	const other = { grantId: 'grant-2', operation: { summary: 'Send message', details: [] } };
	read.mockResolvedValue({ ...snapshot, sessionGrants: [grant, other] });
	revoke.mockResolvedValue(snapshot);
	show();
	const trigger = await screen.findByRole('button', { name: 'Session approvals (2)' });
	trigger.focus();
	await fireEvent.click(trigger);
	const close = await screen.findByRole('button', { name: 'Close' });
	await fireEvent.keyDown(close, { key: 'Escape' });
	await waitFor(() => expect(screen.queryByText('Synthetic project')).toBeNull());
	await fireEvent.click(trigger);
	await fireEvent.click(await screen.findByRole('button', { name: 'Revoke Send message' }));
	expect(revoke).toHaveBeenCalledExactlyOnceWith(
		{ chatId: target.chatId, grantId: other.grantId },
		expect.any(AbortSignal),
	);
	expect(screen.getByRole('button', { name: 'Revoke Start a child' })).toBeTruthy();
	expect(screen.queryByRole('button', { name: 'Revoke Send message' })).toBeNull();
	expect(read).toHaveBeenCalledOnce();
});
it('does not offer session approvals without grants', async () => {
	read.mockResolvedValue({ ...snapshot, sessionGrants: [] });
	show();
	await tick();
	expect(read).toHaveBeenCalledOnce();
	expect(screen.queryByRole('button', { name: /Session approvals/ })).toBeNull();
});
it('closes stale grants and ignores a late response when ownership changes', async () => {
	const pending = Promise.withResolvers<ChatScriptPolicySnapshot>();
	read
		.mockResolvedValueOnce(snapshot)
		.mockResolvedValueOnce({ ...snapshot, agentOwnershipEpoch: 'epoch-2', sessionGrants: [] });
	revoke.mockReturnValue(pending.promise);
	const { rerender } = show();
	await fireEvent.click(await screen.findByRole('button', { name: 'Session approvals (1)' }));
	const button = await screen.findByRole('button', { name: 'Revoke Start a child' });
	await fireEvent.click(button);
	expect(button).toHaveProperty('disabled', true);
	await rerender({ scriptPolicyTarget: { ...target, agentOwnershipEpoch: 'epoch-2' } });
	expect(revoke.mock.calls[0][1].aborted).toBe(true);
	pending.resolve(snapshot);
	await tick();
	expect(screen.queryByText('Synthetic project')).toBeNull();
	expect(screen.queryByRole('button', { name: /Session approvals/ })).toBeNull();
	expect(read).toHaveBeenCalledTimes(2);
});
it('keeps remaining grants accessible after a failed revocation and retries after refresh', async () => {
	read.mockResolvedValue(snapshot);
	revoke
		.mockRejectedValueOnce(new Error('Could not confirm'))
		.mockResolvedValueOnce({ ...snapshot, sessionGrants: [] });
	show();
	await fireEvent.click(await screen.findByRole('button', { name: 'Session approvals (1)' }));
	await fireEvent.click(await screen.findByRole('button', { name: 'Revoke Start a child' }));
	expect((await screen.findByRole('alert')).textContent).toContain('Could not confirm');
	expect(read).toHaveBeenCalledTimes(2);
	await fireEvent.click(screen.getByRole('button', { name: 'Revoke Start a child' }));
	expect(revoke).toHaveBeenCalledTimes(2);
});
