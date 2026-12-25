import { flushSync, mount, unmount } from 'svelte';
import { cleanup, render } from '@testing-library/svelte';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { ConversationEvents } from '$lib/chat/sync/conversation-events.js';
import { AuthStore } from '$lib/stores/auth.svelte.js';
import { LocalSettingsStore } from '$lib/stores/local-settings.svelte.js';
import { WsConnection } from '$lib/ws/connection.svelte.js';
import { openPushFixture } from '$lib/ws/__tests__/push-fixture.js';
import { ChatTranscriptCache } from '$lib/chat/transcript/chat-transcript-cache.svelte.js';
import { ChatSessionsStore } from '$lib/chat/sessions/chat-sessions.svelte.js';
import WorkspaceBoot from '../WorkspaceBoot.svelte';

vi.mock(import('$lib/context'), async original => ({
	...await original(),
	getAuth: () => auth,
	getLocalSettings: () => settings,
}));

let auth: AuthStore;
let settings: LocalSettingsStore;

afterEach(() => {
	cleanup();
	settings.destroy();
	vi.restoreAllMocks();
	vi.unstubAllGlobals();
});

beforeEach(() => {
	vi.stubGlobal('fetch', vi.fn(() => new Promise<Response>(() => {})));
	auth = new AuthStore();
	auth.authDisabled = true;
	auth.availability = 'active';
	settings = new LocalSettingsStore();
});

function boot() {
	return render(WorkspaceBoot, { visible: true, terminalPresentation: null, editorPresentation: null });
}

it.each([
	[1280, 'visible'], [390, 'visible'], [1280, 'hidden'], [390, 'hidden'],
] as const)('registers the router before both connects at width %i when %s', async (width, visibility) => {
	vi.stubGlobal('innerWidth', width);
	vi.spyOn(document, 'visibilityState', 'get').mockReturnValue(visibility);
	const registered = vi.spyOn(ConversationEvents.prototype, 'mount');
	const connect = vi.spyOn(WsConnection.prototype, 'connect').mockImplementation(() => {});
	const view = boot();
	expect(registered).toHaveBeenCalledBefore(connect);
	await view.rerender({ visible: false });
	await view.rerender({ visible: true });
	expect(connect).toHaveBeenCalledTimes(2);
	expect(registered.mock.invocationCallOrder[1]).toBeLessThan(connect.mock.invocationCallOrder[1]);
});

it('flushes before processing reconciliation and saves pending rows at teardown', () => {
	const socket = openPushFixture();
	const applied = vi.spyOn(ChatTranscriptCache.prototype, 'applyMessages');
	const processing = vi.spyOn(ChatSessionsStore.prototype, 'applyProcessingEvent');
	const chatId = 'boot-order';
	const send = (ordinal: number) => socket.send({
		type: 'chat-messages', chatId, transcriptViewId: 'view', firstOrdinal: ordinal, lastOrdinal: ordinal,
		messages: [{ ordinal, message: {
			type: 'assistant-message', timestamp: '2026-01-01T00:00:00.000Z', content: String(ordinal),
		} }],
		resendCandidates: [],
	});
	try {
		const view = mount(WorkspaceBoot, {
			target: document.body,
			props: { visible: true, terminalPresentation: null, editorPresentation: null },
		});
		flushSync();
		socket.open();
		send(1);
		socket.send({ type: 'chat-processing-updated', chatId, phase: 'running' });
		expect(applied).toHaveBeenCalledBefore(processing);
		send(2);
		expect(applied).toHaveBeenCalledOnce();
		void unmount(view);
		expect(new ChatTranscriptCache({ limit: 10 }).hydrate(chatId)?.lastOrdinal).toBe(2);
	} finally {
		socket.close();
	}
});
