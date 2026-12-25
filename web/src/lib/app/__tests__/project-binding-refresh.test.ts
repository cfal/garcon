import { afterEach, describe, expect, it, vi } from 'vitest';
import { ApiError } from '$lib/api/client.js';
import { createChatSessionsStore } from '$lib/chat/sessions/chat-sessions.svelte.js';
import { chatListResponse } from '$lib/chat/sessions/__tests__/chat-list-fixtures.js';
import { ExecutorsStore } from '$lib/executors/executors-store.svelte.js';
import { localExecutor, remoteExecutor } from '$lib/executors/__tests__/fixtures';
import { ProjectResolutionStore } from '$lib/project-paths/project-resolution-store.svelte.js';
import type { ExecutorSnapshot } from '$shared/executors';
import type { ChatListEntry } from '$shared/chat-list';
import type { ProjectResolutionResponse, ProjectTarget } from '$shared/project-resolution';
import { ProjectBindingRefresh } from '../project-binding-refresh.js';

const REMOTE = remoteExecutor.id;
const remoteFilesExecutor = {
	...remoteExecutor,
	executorServices: { ...remoteExecutor.executorServices, files: true },
};

function chatEntry(id: string, overrides: Partial<ChatListEntry> = {}): ChatListEntry {
	return {
		id,
		parentChatId: null,
		lineage: null,
		agentId: 'codex',
		agentOwnershipEpoch: 'epoch-1',
		model: 'default',
		permissionMode: 'default',
		thinkingMode: 'none',
		agentSettings: { ownerId: 'codex', schemaVersion: 1, values: {} },
		title: `Chat ${id}`,
		projectPath: '/project',
		orderGroup: 'normal',
		tags: [],
		activity: {
			createdAt: '2026-12-01T00:00:00.000Z',
			lastActivityAt: '2026-12-01T00:00:00.000Z',
			lastReadAt: '2026-12-01T00:00:00.000Z',
		},
		preview: { lastMessage: 'Preview' },
		isPinned: false,
		isArchived: false,
		isActive: false,
		isProcessing: false,
		processingPhase: null,
		activityStatus: null,
		canReloadFromNativeHistory: false,
		isUnread: false,
		...overrides,
	};
}

function chatTarget(chatId: string, projectPath: string, executorId: string = 'local') {
	return { kind: 'chat', chatId, projectPath, executorId } as const;
}

function changedOnServer() {
	return new ApiError(409, 'Project path changed', 'PROJECT_PATH_CHANGED');
}

function bindingRevision(store: ProjectResolutionStore, target: ProjectTarget): number {
	const key = store.lifecycleKey(target);
	return Number(key.slice(key.lastIndexOf('\u0000') + 1));
}

function settled(): Promise<void> {
	return new Promise((resolve) => setTimeout(resolve, 0));
}

function harness(executors: readonly ExecutorSnapshot[] = [localExecutor]) {
	const chatSessions = createChatSessionsStore({
		listChats: vi.fn(async () => chatListResponse()),
	});
	const refresh = vi.spyOn(chatSessions, 'quietRefreshChats').mockResolvedValue(undefined);
	const resolveProject = vi.fn(
		async (target: ProjectTarget): Promise<ProjectResolutionResponse> => ({
			target,
			resolution: { kind: 'available', effectiveProjectKey: target.projectPath },
		}),
	);
	const executorsStore = new ExecutorsStore();
	executorsStore.applySnapshot(executors);
	const bindings = new ProjectBindingRefresh(chatSessions);
	const projectResolution = new ProjectResolutionStore(
		resolveProject,
		bindings.bindingChanged,
		executorsStore,
	);
	const list = (...entries: ChatListEntry[]) => {
		for (const entry of entries) chatSessions.upsertServerChat(entry);
		refresh.mockClear();
	};
	return { chatSessions, refresh, resolveProject, projectResolution, bindings, list };
}

async function reportChanged(h: ReturnType<typeof harness>, target: ProjectTarget): Promise<void> {
	h.resolveProject.mockRejectedValueOnce(changedOnServer());
	const lease = h.projectResolution.retain(target);
	await lease.resolve();
	lease.release();
}

describe('ProjectBindingRefresh', () => {
	const disposables: Array<{ destroy(): void }> = [];

	afterEach(() => {
		for (const disposable of disposables.splice(0)) disposable.destroy();
	});

	function started(executors: readonly ExecutorSnapshot[] = [localExecutor]) {
		const h = harness(executors);
		h.bindings.start(h.projectResolution);
		disposables.push(h.bindings, h.projectResolution);
		return h;
	}

	describe('binding reports', () => {
		it('quietly refreshes the chat list when the server reports a changed project binding', async () => {
			const h = started();
			h.list(chatEntry('chat-1'));

			await reportChanged(h, chatTarget('chat-1', '/project'));

			expect(h.refresh).toHaveBeenCalledOnce();
		});

		it('coalesces reports for one chat while its refresh is pending', async () => {
			const h = started();
			h.list(chatEntry('chat-1'));
			const pending = Promise.withResolvers<void>();
			h.refresh.mockReturnValue(pending.promise);

			await reportChanged(h, chatTarget('chat-1', '/project'));
			await reportChanged(h, chatTarget('chat-1', '/project'));
			expect(h.refresh).toHaveBeenCalledOnce();

			pending.resolve();
			await pending.promise;
			await settled();
			await reportChanged(h, chatTarget('chat-1', '/project'));

			expect(h.refresh).toHaveBeenCalledTimes(2);
		});

		it('coalesces per chat, so a remote chat does not wait on a local one', async () => {
			const h = started([localExecutor, remoteFilesExecutor]);
			h.list(chatEntry('local-chat'), chatEntry('remote-chat', { executorId: REMOTE }));
			const pending = Promise.withResolvers<void>();
			h.refresh.mockReturnValue(pending.promise);

			await reportChanged(h, chatTarget('local-chat', '/project'));
			await reportChanged(h, chatTarget('remote-chat', '/project', REMOTE));

			expect(h.refresh).toHaveBeenCalledTimes(2);
			pending.resolve();
			await pending.promise;
		});

		it('ignores a report for a path the chat no longer declares', async () => {
			const h = started();
			h.list(chatEntry('chat-1', { projectPath: '/moved' }));

			await reportChanged(h, chatTarget('chat-1', '/project'));

			expect(h.refresh).not.toHaveBeenCalled();
		});

		it('ignores a report for a chat that is no longer listed', async () => {
			const h = started();

			await reportChanged(h, chatTarget('chat-gone', '/project'));

			expect(h.refresh).not.toHaveBeenCalled();
		});

		it('refreshes again after a refresh fails', async () => {
			const h = started();
			h.list(chatEntry('chat-1'));
			h.refresh.mockRejectedValueOnce(new Error('Offline'));

			await reportChanged(h, chatTarget('chat-1', '/project'));
			await settled();
			await reportChanged(h, chatTarget('chat-1', '/project'));

			expect(h.refresh).toHaveBeenCalledTimes(2);
		});

		it('lets an in-flight refresh finish after disposal without starting another', async () => {
			const h = started();
			h.list(chatEntry('chat-1'));
			const pending = Promise.withResolvers<void>();
			h.refresh.mockReturnValue(pending.promise);
			await reportChanged(h, chatTarget('chat-1', '/project'));

			h.bindings.destroy();
			pending.resolve();
			await pending.promise;
			await settled();
			await reportChanged(h, chatTarget('chat-1', '/project'));

			expect(h.refresh).toHaveBeenCalledOnce();
		});

		it('ignores a report that settles after the resolution store was destroyed', async () => {
			const h = started();
			h.list(chatEntry('chat-1'));
			const response = Promise.withResolvers<ProjectResolutionResponse>();
			h.resolveProject.mockReturnValueOnce(response.promise);
			const lease = h.projectResolution.retain(chatTarget('chat-1', '/project'));
			const outcome = lease.resolve();

			h.bindings.destroy();
			h.projectResolution.destroy();
			response.reject(changedOnServer());
			await outcome;
			lease.release();

			expect(h.refresh).not.toHaveBeenCalled();
		});
	});

	describe('binding changes', () => {
		it('marks the server chats that exist when tracking starts and leaves drafts alone', () => {
			const h = harness();
			h.list(chatEntry('chat-1'));
			h.chatSessions.createDraft({
				id: 'draft-1',
				projectPath: '/draft',
				startup: {
					agentId: 'codex',
					model: 'default',
					permissionMode: 'default',
					thinkingMode: 'none',
					agentSettings: { ownerId: 'codex', schemaVersion: 1, values: {} },
					firstMessage: '',
				},
			});
			disposables.push(h.bindings, h.projectResolution);

			h.bindings.start(h.projectResolution);

			expect(bindingRevision(h.projectResolution, chatTarget('chat-1', '/project'))).toBe(1);
			expect(bindingRevision(h.projectResolution, chatTarget('draft-1', '/draft'))).toBe(0);
		});

		it('disposes the retained targets of a chat when its project binding changes', async () => {
			const h = started();
			h.list(chatEntry('chat-1'));
			const lease = h.projectResolution.retain(chatTarget('chat-1', '/project'));
			await lease.resolve();
			expect(lease.snapshot.kind).toBe('available');

			h.chatSessions.patchChat('chat-1', { projectPath: '/moved' });

			expect(lease.snapshot).toEqual({ kind: 'unchecked' });
			expect(bindingRevision(h.projectResolution, chatTarget('chat-1', '/moved'))).toBe(2);
			lease.release();
		});

		it('removes the retained targets of a chat when its project path is cleared', async () => {
			const h = started();
			h.list(chatEntry('chat-1'));
			const lease = h.projectResolution.retain(chatTarget('chat-1', '/project'));
			await lease.resolve();

			h.chatSessions.removeChat('chat-1');

			expect(lease.snapshot).toEqual({ kind: 'unchecked' });
			lease.release();
		});

		it('stops forwarding binding changes once disposed', async () => {
			const h = started();
			h.list(chatEntry('chat-1'));
			h.bindings.destroy();
			const lease = h.projectResolution.retain(chatTarget('chat-1', '/project'));
			await lease.resolve();

			h.chatSessions.patchChat('chat-1', { projectPath: '/moved' });

			expect(lease.snapshot.kind).toBe('available');
			lease.release();
		});

		it('disposes only the executor a chat left when it changes executor', async () => {
			const h = started([localExecutor, remoteFilesExecutor]);
			h.list(chatEntry('remote-chat', { executorId: REMOTE }), chatEntry('local-chat'));
			const remoteLease = h.projectResolution.retain(chatTarget('remote-chat', '/project', REMOTE));
			const localLease = h.projectResolution.retain(chatTarget('local-chat', '/project'));
			await remoteLease.resolve();
			await localLease.resolve();

			h.chatSessions.patchChat('remote-chat', { executorId: 'local' });

			expect(remoteLease.snapshot).toEqual({ kind: 'unchecked' });
			expect(localLease.snapshot.kind).toBe('available');

			h.chatSessions.patchChat('local-chat', { executorId: REMOTE });

			expect(localLease.snapshot).toEqual({ kind: 'unchecked' });
			remoteLease.release();
			localLease.release();
		});

		it('treats a chat without an executor as bound to Local', async () => {
			const h = started([localExecutor, remoteFilesExecutor]);
			h.list(chatEntry('legacy-chat', { executorId: undefined }));
			const lease = h.projectResolution.retain(chatTarget('legacy-chat', '/project'));
			await lease.resolve();

			h.chatSessions.patchChat('legacy-chat', { executorId: 'local' });

			expect(lease.snapshot.kind).toBe('available');

			h.chatSessions.patchChat('legacy-chat', { executorId: REMOTE });

			expect(lease.snapshot).toEqual({ kind: 'unchecked' });
			lease.release();
		});
	});
});
