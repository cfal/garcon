import { render } from '@testing-library/svelte';
import { flushSync } from 'svelte';
import type { EventRouterStores } from '../router.svelte.js';
import RouterIntegrationHost from './RouterIntegrationHost.svelte';
import { openPushFixture } from '$lib/ws/__tests__/push-fixture.js';
import { ConversationEvents } from '../conversation-events.js';

export function renderRouterWithRawMessages(frames: Record<string, unknown>[], stores: EventRouterStores) {
	const socket = openPushFixture();
	const events = new ConversationEvents(socket.ws);
	try {
		const host = render(RouterIntegrationHost, { stream: events, stores });
		socket.open();
		for (const frame of frames) socket.send(frame);
		flushSync();
		return host;
	} finally {
		socket.close();
	}
}
