import { cleanup, render, screen } from '@testing-library/svelte';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { tick } from 'svelte';
import { getChatScriptPolicy } from '$lib/api/script-permissions';
import type { ChatScriptPolicySnapshot } from '$shared/script-permissions';
import { WsConnection } from '$lib/ws/connection.svelte';
import { scriptPolicyFixture } from '../../../../../test/script-policy';
import ScriptPolicyScopePoolTestHost from './ScriptPolicyScopePoolTestHost.svelte';

vi.mock('$lib/api/script-permissions', () => ({
	getChatScriptPolicy: vi.fn(),
}));

const snapshot: ChatScriptPolicySnapshot = {
	chatId: 'chat-1',
	transcriptViewId: 'view-1',
	agentOwnershipEpoch: 'epoch-1',
	policyRevision: 'policy-1',
	chatScriptPermissions: 'executor',
	ceiling: scriptPolicyFixture('allow'),
	effective: scriptPolicyFixture('allow'),
	approval: null,
	sessionGrants: [],
	activities: [],
};

describe('ScriptPolicyScope sharing', () => {
	afterEach(() => {
		cleanup();
		vi.resetAllMocks();
	});

	it('shares reads and listeners until the final consumer releases', async () => {
		const pending = Promise.withResolvers<ChatScriptPolicySnapshot>();
		vi.mocked(getChatScriptPolicy).mockReturnValue(pending.promise);
		const connection = new WsConnection();
		connection.isConnected = true;
		const onMessageType = vi.spyOn(connection, 'onMessageType');
		const onConnectionChange = vi.spyOn(connection, 'onConnectionChange');
		const { component } = render(ScriptPolicyScopePoolTestHost, { connection });

		expect((await screen.findByTestId('policy-scope-shared')).textContent).toBe('true');
		expect(getChatScriptPolicy).toHaveBeenCalledOnce();
		expect(onMessageType.mock.calls.map(([type]) => type)).toEqual([
			'chat-script-permissions-invalidated',
			'settings-changed',
			'executors-changed',
		]);
		expect(onConnectionChange).toHaveBeenCalledOnce();
		const signal = vi.mocked(getChatScriptPolicy).mock.calls[0][1];

		component.stopSecond();
		await tick();
		expect(screen.getByTestId('policy-scope-first').textContent).toBe('true');
		expect(screen.getByTestId('policy-scope-second').textContent).toBe('false');
		expect(signal.aborted).toBe(false);
		expect(getChatScriptPolicy).toHaveBeenCalledOnce();

		component.stopFirst();
		await tick();
		expect(screen.getByTestId('policy-scope-first').textContent).toBe('false');
		expect(signal.aborted).toBe(true);
		pending.resolve(snapshot);
		await pending.promise;
		await tick();
	});
});
