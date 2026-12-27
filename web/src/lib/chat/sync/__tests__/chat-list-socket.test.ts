import { describe, expect, it, vi } from 'vitest';
import { ChatSessionsStore } from '$lib/chat/sessions/chat-sessions.svelte.js';
import { chatListResponse } from '$lib/chat/sessions/__tests__/chat-list-fixtures.js';
import { workflowSidebarRun } from '$lib/workflows/__tests__/workflow-fixtures.js';
import type { ChatListResponse } from '$shared/chat-list';
import { openPushFixture } from '$lib/ws/__tests__/push-fixture';
import { ExecutorsStore } from '$lib/executors/executors-store.svelte.js';
import { TicketsInvalidationHub } from '$lib/tickets/catalog/tickets-invalidation-hub';
import { subscribeWorkspaceEvents } from '$lib/events/workspace-router';

describe('chat list over the socket', () => {
	it('coalesces workflow invalidations into the initial shared chat-list lifecycle', async () => {
		const fixture = openPushFixture();
		const requests: PromiseWithResolvers<ChatListResponse>[] = [];
		const listChats = vi.fn(() => {
			const request = Promise.withResolvers<ChatListResponse>();
			requests.push(request);
			return request.promise;
		});
		const chatSessions = new ChatSessionsStore({ listChats });
		const invalidate = vi.fn();
		const unsubscribe = subscribeWorkspaceEvents(fixture.ws, {
			apiProviders: { invalidate: vi.fn() },
			chatBoardInvalidations: { publish: vi.fn() },
			executors: new ExecutorsStore(),
			preambles: { refreshIfLoaded: vi.fn() },
			preambleSelections: { publish: vi.fn() },
			remoteSettings: { applyBroadcast: vi.fn() },
			scheduledPrompts: { refreshIfLoaded: vi.fn() },
			snippets: { refreshIfLoaded: vi.fn() },
			ticketsInvalidations: new TicketsInvalidationHub(),
			chatSessions,
			workflows: { invalidate },
		});
		const initial = chatSessions.refreshChats();
		try {
			expect(requests).toHaveLength(1);
			fixture.send({ type: 'workflows-invalidated', revision: 2 });
			fixture.send({ type: 'workflows-invalidated', revision: 3 });
			expect(requests).toHaveLength(1);
			requests[0].resolve(chatListResponse({ workflowRuns: [workflowSidebarRun('run-old')] }));
			await vi.waitFor(() => expect(requests).toHaveLength(2));
			requests[1].resolve(chatListResponse({ workflowRuns: [workflowSidebarRun('run-current')] }));
			await initial;
			await vi.waitFor(() => {
				expect(chatSessions.workflowRuns.map((run) => run.runId)).toEqual(['run-current']);
			});
			expect(chatSessions.sidebarOrder).toEqual(['run-current']);
			expect(invalidate).toHaveBeenCalledTimes(2);
		} finally {
			for (const request of requests) request.resolve(chatListResponse());
			unsubscribe();
			fixture.close();
		}
	});
});
