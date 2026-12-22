import { expect, it, vi } from 'vitest';
import {
	ChatScriptPermissionsInvalidatedMessage,
	ExecutorsChangedMessage,
} from '$shared/ws-events';
import { subscribeScriptPolicyEvents } from '../script-policy-events';

it('refreshes the subscribed chat, active authority changes, and reconnect, then unsubscribes all', () => {
	const invalidate = vi.fn();
	const onConnection = vi.fn();
	const removeMessage = vi.fn();
	const removeConnection = vi.fn();
	let chatListener: (message: ChatScriptPermissionsInvalidatedMessage) => void = () => {};
	let settingsListener: () => void = () => {};
	let executorsListener: (message: ExecutorsChangedMessage) => void = () => {};
	let connectionListener: (connected: boolean) => void = () => {};
	const stop = subscribeScriptPolicyEvents({
		onMessageType(type, listener) {
			if (type === 'chat-script-permissions-invalidated') {
				chatListener = listener as typeof chatListener;
			} else if (type === 'settings-changed') {
				settingsListener = listener as typeof settingsListener;
			} else if (type === 'executors-changed') {
				executorsListener = listener as typeof executorsListener;
			}
			return removeMessage;
		},
		onConnectionChange(listener) {
			connectionListener = listener;
			return removeConnection;
		},
	}, '1700000000000001', invalidate, onConnection);
	chatListener(new ChatScriptPermissionsInvalidatedMessage('1700000000000002'));
	connectionListener(false);
	expect(invalidate).not.toHaveBeenCalled();
	settingsListener();
	executorsListener(new ExecutorsChangedMessage([]));
	chatListener(new ChatScriptPermissionsInvalidatedMessage('1700000000000001'));
	connectionListener(true);
	expect(invalidate).toHaveBeenCalledTimes(3);
	expect(onConnection.mock.calls).toEqual([[false], [true]]);
	stop();
	expect(removeMessage).toHaveBeenCalledTimes(3);
	expect(removeConnection).toHaveBeenCalledOnce();
});
