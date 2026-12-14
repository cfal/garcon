import { expect, it, vi } from 'vitest';
import { ChatScriptPermissionsInvalidatedMessage } from '$shared/ws-events';
import { subscribeScriptPolicyEvents } from '../script-policy-events';

it('refreshes only the subscribed chat and reconnect, then unsubscribes both', () => {
	const invalidate = vi.fn();
	const onConnection = vi.fn();
	const removeMessage = vi.fn();
	const removeConnection = vi.fn();
	let messageListener: (message: ChatScriptPermissionsInvalidatedMessage) => void = () => {};
	let connectionListener: (connected: boolean) => void = () => {};
	const stop = subscribeScriptPolicyEvents({
		onMessageType(type, listener) {
			expect(type).toBe('chat-script-permissions-invalidated');
			messageListener = listener as typeof messageListener;
			return removeMessage;
		},
		onConnectionChange(listener) {
			connectionListener = listener;
			return removeConnection;
		},
	}, '1700000000000001', invalidate, onConnection);
	messageListener(new ChatScriptPermissionsInvalidatedMessage('1700000000000002'));
	connectionListener(false);
	expect(invalidate).not.toHaveBeenCalled();
	messageListener(new ChatScriptPermissionsInvalidatedMessage('1700000000000001'));
	connectionListener(true);
	expect(invalidate).toHaveBeenCalledOnce();
	expect(onConnection.mock.calls).toEqual([[false], [true]]);
	stop();
	expect(removeMessage).toHaveBeenCalledOnce();
	expect(removeConnection).toHaveBeenCalledOnce();
});
