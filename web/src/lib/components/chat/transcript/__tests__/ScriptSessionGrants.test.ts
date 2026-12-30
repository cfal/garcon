import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { tick } from 'svelte';
import { afterEach, afterAll, beforeAll, expect, it, vi } from 'vitest';
import { getChatScriptPolicy, revokeScriptGrant } from '$lib/api/script-permissions';
import * as policyEvents from '$lib/chat/conversation/script-policy-events';
import {
	OverlayBackedTranscript,
	seedTranscript,
} from '$lib/chat/transcript/__tests__/transcript-fixture.js';
import { createLocalSettingsStore } from '$lib/stores/local-settings.svelte.js';
import { GarconScriptToolUseMessage } from '$shared/chat-types';
import type { ChatScriptPolicySnapshot } from '$shared/script-permissions';
import { scriptPolicyFixture } from '../../../../../test/script-policy';
import { installResizeObserverHarness } from '$lib/components/shared/__tests__/resize-observer-harness.js';
import { ConversationFeedProjectionState } from '../conversation-feed-projection-state.svelte.js';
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
it.each([true, false])(
	'updates mounted script status without reconciling the feed on policy refresh (grouped=%s)',
	async (grouped) => {
		const chatId = '1700000000000001';
		const transcriptViewId = '3502b645-222b-49d2-ac39-1c91f9fb1174';
		const toolId = `garcon-script:${transcriptViewId}`;
		const transcript = new OverlayBackedTranscript();
		const message = new GarconScriptToolUseMessage(
			'2026-08-03T00:00:00.000Z',
			toolId,
			{ code: 'return 1' },
			'ordinary',
		);
		seedTranscript(transcript, chatId, transcriptViewId, [{ ordinal: 1, message }], {
			lastOrdinal: 1,
			pageOldestOrdinal: 1,
			nextBeforeOrdinal: null,
			hasMore: false,
		});
		const localSettings = createLocalSettingsStore();
		localSettings.combineToolUseMessages = grouped;
		const scriptPolicyTarget = { ...target, chatId, transcriptViewId };
		const policy = { ...snapshot, ...scriptPolicyTarget };
		const pending = Promise.withResolvers<ChatScriptPolicySnapshot>();
		read.mockResolvedValueOnce(policy).mockReturnValueOnce(pending.promise);
		const subscribe = vi.spyOn(policyEvents, 'subscribeScriptPolicyEvents');
		render(ConversationFeedTestHost, {
			chatContext: { chatId, executorId: 'local', projectPath: '/workspace' },
			transcript,
			localSettings,
			scriptPolicyTarget,
		});
		await screen.findByRole('button', { name: 'Session approvals (1)' });
		if (grouped) {
			await fireEvent.click(await screen.findByRole('button', { name: 'Execute garcon-script' }));
		}
		const scriptRow = async (status: string) =>
			(await screen.findByText(status)).closest('[data-garcon-script-tool]');
		const row = await scriptRow('Status unavailable');
		expect(row).not.toBeNull();

		const reconcile = vi.spyOn(ConversationFeedProjectionState.prototype, 'reconcile');
		const [, , invalidate] = subscribe.mock.calls[0];
		invalidate();
		expect(await scriptRow('Checking status')).toBe(row);
		pending.resolve({
			...policy,
			activities: [
				{ requestViewId: transcriptViewId, requestOrdinal: 1, toolId, phase: 'running' },
			],
		});
		expect(await scriptRow('Running')).toBe(row);
		expect(reconcile).not.toHaveBeenCalled();
	},
);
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
