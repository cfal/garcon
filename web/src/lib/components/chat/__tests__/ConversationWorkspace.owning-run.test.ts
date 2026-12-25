import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import ConversationWorkspaceEscapeHost, {
	type OwningRunRequest,
} from './ConversationWorkspaceEscapeHost.svelte';
import { getChatExecutionControl, getChatMessages, stopChat } from '$lib/api/chats.js';
import { getChatScriptPolicy, setChatScriptPermissions } from '$lib/api/script-permissions';
import { getGitRefs } from '$lib/api/git.js';
import type { ChatScriptPolicySnapshot } from '$shared/script-permissions';
import { scriptPolicyFixture } from '../../../../test/script-policy';
import type { WorkflowSidebarRun } from '$shared/workflow-types';
import type { ChatViewSurfaceId, WorkspaceWindowId } from '$lib/workspace/surface-types.js';
import { ConversationPlacementService } from '$lib/workspace/placement/conversation-placement.js';
import { createPlacementHarness } from '$lib/workspace/__tests__/placement-test-harness.js';
import { CANONICAL_CHAT_SURFACE_ID, canonicalWorkspaceSnapshot } from '$lib/workspace/canonical-layout.js';
import { createNotificationsStore } from '$lib/stores/notifications.svelte.js';

vi.mock('$lib/api/chats.js', () => ({
	compactChat: vi.fn(),
	createQueuedInput: vi.fn(),
	deleteQueuedInput: vi.fn(),
	forkChat: vi.fn(),
	forkRunChat: vi.fn(),
	selfHandoffRunChat: vi.fn(),
	getChatMessages: vi.fn(),
	getChatExecutionControl: vi.fn(),
	interruptAndSendChat: vi.fn(),
	pauseChatQueue: vi.fn(),
	resumeChatQueue: vi.fn(),
	runChat: vi.fn(),
	steerChat: vi.fn(),
	steerQueuedEntry: vi.fn(),
	sendPermissionDecision: vi.fn(),
	startChat: vi.fn(),
	stopChat: vi.fn(),
	replaceQueuedInput: vi.fn(),
	updateChatModel: vi.fn(),
	updateExecutionSettings: vi.fn(),
}));

vi.mock('$lib/api/script-permissions', () => ({
	getChatScriptPolicy: vi.fn(),
	setChatScriptPermissions: vi.fn(),
}));

vi.mock('$lib/api/git.js', async (importOriginal) => {
	const actual = await importOriginal<typeof import('$lib/api/git.js')>();
	return { ...actual, getGitRefs: vi.fn() };
});

vi.mock('$lib/chat/sync/router.svelte.js', () => ({
	createEventRouter: vi.fn(),
}));

vi.mock('$lib/chat/sync/reconnect-coordinator.svelte', () => ({
	ChatReconnectCoordinator: class {
		constructor(_options: { onBackgroundMessages: unknown }) {}
		mount(): void {}
	},
}));

vi.mock('$lib/components/chat/transcript/ConversationFeed.svelte', async () => ({
	default: (await import('../transcript/__tests__/ConversationFeedStub.svelte')).default,
}));

vi.mock('$lib/components/chat/composer/PromptComposer.svelte', async () => ({
	default: (await import('../composer/__tests__/PromptComposerStub.svelte')).default,
}));

vi.mock('$lib/components/git/NewBranchModal.svelte', async () => ({
	default: (await import('./GenericStub.svelte')).default,
}));

vi.mock('$lib/components/chat/queue/QueueControls.svelte', async () => ({
	default: (await import('../queue/__tests__/QueueControlsCapabilityStub.svelte')).default,
}));

vi.mock('$lib/components/chat/queue/QueuedInputEditorDialog.svelte', async () => ({
	default: (await import('./GenericStub.svelte')).default,
}));

const mockGetChatMessages = vi.mocked(getChatMessages);
const mockGetChatExecutionControl = vi.mocked(getChatExecutionControl);
const mockStopChat = vi.mocked(stopChat);
const mockGetGitRefs = vi.mocked(getGitRefs);
const mockGetChatScriptPolicy = vi.mocked(getChatScriptPolicy);
const mockSetChatScriptPermissions = vi.mocked(setChatScriptPermissions);

const scriptPolicySnapshot: ChatScriptPolicySnapshot = {
	chatId: 'chat-1',
	transcriptViewId: 'gen-1',
	agentOwnershipEpoch: 'epoch-1',
	policyRevision: 'policy-1',
	chatScriptPermissions: 'executor',
	ceiling: scriptPolicyFixture('allow'),
	effective: scriptPolicyFixture('allow'),
	approval: null,
	sessionGrants: [],
	activities: [],
};

function ownedRun(
	runId = 'run-owner',
	ownedChatIds: readonly string[] = ['chat-1'],
): WorkflowSidebarRun {
	return {
		runId,
		name: runId,
		status: 'running',
		origin: { kind: 'manual' },
		updatedAt: '2026-01-02T00:00:00.000Z',
		journalVersion: 1,
		attention: { running: 0, awaitingDecision: 0, failed: 0, unknown: 0, budgetLimited: 0 },
		hasUnresolvedAttempts: false,
		links: [],
		linksTruncated: false,
		projectPath: '/workspace/project',
		executorId: 'local',
		childChatIds: [...ownedChatIds],
		ownedChatIds: [...ownedChatIds],
		isArchived: false,
		isPinned: false,
	};
}

describe('ConversationWorkspace openOwningRun', () => {
	beforeEach(() => {
		mockGetChatMessages.mockResolvedValue({
			historyState: { kind: 'complete' },
			chatId: 'chat-1',
			transcriptViewId: 'gen-1',
			messages: [],
			lastOrdinal: 0,
			pageOldestOrdinal: 0,
			pageNewestOrdinal: 0,
			nextBeforeOrdinal: null,
			hasMore: false,
			limit: 50,
			resendCandidates: [],
		} as Awaited<ReturnType<typeof getChatMessages>>);
		mockGetChatExecutionControl.mockResolvedValue({
			success: true,
			chatId: 'chat-1',
			control: {
				serverInstanceId: 'server-instance-test',
				queue: {
					entries: [],
					steeringEntryId: null,
					recentlyDispatched: [],
					pause: null,
					reorderRevision: 0,
				},
				version: 0,
				updatedAt: null,
			},
		});
		mockStopChat.mockResolvedValue({
			success: true,
			outcome: 'interrupt-requested',
			commandType: 'stop',
			clientRequestId: 'cmd-stop',
			status: 'accepted',
			acceptedAt: '2026-01-01T00:00:00.000Z',
			control: {
				serverInstanceId: 'server-instance-test',
				queue: {
					entries: [],
					steeringEntryId: null,
					recentlyDispatched: [],
					pause: null,
					reorderRevision: 0,
				},
				version: 0,
				updatedAt: null,
			},
		});
		mockGetGitRefs.mockReset();
		mockGetGitRefs.mockResolvedValue({ refs: [] });
		mockGetChatScriptPolicy.mockResolvedValue(scriptPolicySnapshot);
		mockSetChatScriptPermissions.mockImplementation(async (request) => ({
			...scriptPolicySnapshot,
			chatScriptPermissions: request.chatScriptPermissions,
			policyRevision: 'policy-2',
		}));
	});

	afterEach(() => {
		cleanup();
		document.body.innerHTML = '';
		vi.clearAllMocks();
	});

	it('keeps a queued delegate request current when archiving preserves its parent', async () => {
		const harness = createPlacementHarness({ initial: canonicalWorkspaceSnapshot() });
		harness.publish([{ type: 'set-window-chat', windowId: 'window-main', chatId: 'chat-1' }]);
		const service = new ConversationPlacementService({
			...harness.deps,
			async commitWithPresentationTarget(...args) {
				await Promise.resolve();
				return harness.deps.commitWithPresentationTarget(...args);
			},
		});
		const open = vi.fn(service.openRelated.bind(service));
		const { component } = render(ConversationWorkspaceEscapeHost, {
			usePanelActions: true,
			onOpenDelegate: open,
		});
		await waitFor(() => expect(component.hasPanelActions()).toBe(true));
		component.requestDelegate();
		expect(open).toHaveBeenCalledOnce();
		expect(harness.present).not.toHaveBeenCalled();
		expect(component.archiveDelegate()).toMatchObject({ isArchived: true, parentChatId: 'chat-1' });
		const [request] = open.mock.calls[0];
		expect(request.isCurrent()).toBe(true);
		await expect(open.mock.results[0].value).resolves.toBe(CANONICAL_CHAT_SURFACE_ID);
		expect(harness.snapshot.surfaces[CANONICAL_CHAT_SURFACE_ID]).toMatchObject({ chatId: 'child' });
	});

	it.each([true, false])(
		'binds tray Workflow clicks to workspace.openRelated with swap=%s on desktop',
		async (swap) => {
			const onOpenOwningRun = vi.fn().mockResolvedValue(null);
			render(ConversationWorkspaceEscapeHost, {
				owningRuns: [ownedRun()],
				swapDraggedOpenChats: swap,
				sourceWindowId: 'window-files' as WorkspaceWindowId,
				usePanelActions: true,
				onOpenOwningRun,
			});

			const trigger = await screen.findByRole('button', { name: 'Workflow' });
			expect(trigger.getAttribute('data-owning-run-id')).toBe('run-owner');
			await fireEvent.click(trigger);

			await waitFor(() => expect(onOpenOwningRun).toHaveBeenCalledOnce());
			const request = onOpenOwningRun.mock.calls[0]?.[0] as OwningRunRequest;
			expect(request.target.runId).toBe('run-owner');
			expect(request.sourceSurfaceId).toBe(CANONICAL_CHAT_SURFACE_ID);
			expect(request.sourceChatId).toBe('chat-1');
			expect(request.windowId).toBe('window-files');
			expect(request.mobile).toBe(false);
			expect(request.swap).toBe(swap);
			expect(request.isCurrent()).toBe(true);
		},
	);

	it('passes mobile and currentWindowId on mobile', async () => {
		const onOpenOwningRun = vi.fn().mockResolvedValue(null);
		render(ConversationWorkspaceEscapeHost, {
			owningRuns: [ownedRun()],
			mobile: true,
			sourceWindowId: 'window-files' as WorkspaceWindowId,
			usePanelActions: true,
			onOpenOwningRun,
		});

		await fireEvent.click(await screen.findByRole('button', { name: 'Workflow' }));
		await waitFor(() => expect(onOpenOwningRun).toHaveBeenCalledOnce());
		const request = onOpenOwningRun.mock.calls[0]?.[0] as OwningRunRequest;
		expect(request.mobile).toBe(true);
		expect(request.windowId).toBe('window-main');
	});

	it('rejects stale ownership in isCurrent and before dispatch without targeting a stale run', async () => {
		const onOpenOwningRun = vi.fn().mockResolvedValue(null);
		const { rerender } = render(ConversationWorkspaceEscapeHost, {
			owningRuns: [ownedRun('run-a')],
			usePanelActions: true,
			onOpenOwningRun,
		});

		await fireEvent.click(await screen.findByRole('button', { name: 'Workflow' }));
		await waitFor(() => expect(onOpenOwningRun).toHaveBeenCalledOnce());
		const staleRequest = onOpenOwningRun.mock.calls[0]?.[0] as OwningRunRequest;
		expect(staleRequest.isCurrent()).toBe(true);

		await rerender({ owningRuns: [ownedRun('run-b')] });
		expect(staleRequest.isCurrent()).toBe(false);
		expect(
			screen.getByRole('button', { name: 'Workflow' }).getAttribute('data-owning-run-id'),
		).toBe('run-b');

		await rerender({ owningRuns: [] });
		expect(staleRequest.isCurrent()).toBe(false);
		expect(screen.queryByRole('button', { name: 'Workflow' })).toBeNull();
		expect(onOpenOwningRun).toHaveBeenCalledOnce();
	});

	it('invalidates isCurrent when the workflow workspace owner epoch changes', async () => {
		const onOpenOwningRun = vi.fn().mockResolvedValue(null);
		const { rerender } = render(ConversationWorkspaceEscapeHost, {
			owningRuns: [ownedRun()],
			workflowOwnerEpoch: 1,
			usePanelActions: true,
			onOpenOwningRun,
		});

		await fireEvent.click(await screen.findByRole('button', { name: 'Workflow' }));
		await waitFor(() => expect(onOpenOwningRun).toHaveBeenCalledOnce());
		const request = onOpenOwningRun.mock.calls[0]?.[0] as OwningRunRequest;
		expect(request.isCurrent()).toBe(true);
		await rerender({ owningRuns: [ownedRun()], workflowOwnerEpoch: 2 });
		expect(request.isCurrent()).toBe(false);
	});

	it('dispatches placement synchronously for the owning run without pre-opening a session', async () => {
		const events: string[] = [];
		const placement = Promise.withResolvers<unknown>();
		const onOpenOwningRun = vi.fn((request: OwningRunRequest) => {
			events.push(`place:${request.target.runId}`);
			return placement.promise;
		});
		render(ConversationWorkspaceEscapeHost, {
			owningRuns: [ownedRun()],
			usePanelActions: true,
			onOpenOwningRun,
		});

		await fireEvent.click(await screen.findByRole('button', { name: 'Workflow' }));
		expect(events).toEqual(['place:run-owner']);
		expect(onOpenOwningRun).toHaveBeenCalledOnce();
		placement.resolve(null);
	});

	it('ignores dispatcher calls from non-rendered panels and non-owned chats', async () => {
		const onOpenOwningRun = vi.fn().mockResolvedValue(null);
		const { component } = render(ConversationWorkspaceEscapeHost, {
			owningRuns: [ownedRun()],
			usePanelActions: true,
			onOpenOwningRun,
		});
		await waitFor(() => expect(component.hasPanelActions()).toBe(true));

		component.requestOwningRun('chat-view:other' as ChatViewSurfaceId, 'chat-1', 'run-owner');
		component.requestOwningRun(CANONICAL_CHAT_SURFACE_ID, 'other-chat', 'run-owner');
		component.requestOwningRun(CANONICAL_CHAT_SURFACE_ID, 'chat-1', 'run-unrelated');
		expect(onOpenOwningRun).not.toHaveBeenCalled();
	});

	it('hides Workflow for contacted-only links and never opens them through openOwningRun', async () => {
		const onOpenOwningRun = vi.fn().mockResolvedValue(null);
		const { component } = render(ConversationWorkspaceEscapeHost, {
			owningRuns: [
				{
					...ownedRun('contactor', []),
					links: [{ operationId: 'resume', attempt: 1, chatId: 'chat-1', attemptCount: 1 }],
				},
			],
			usePanelActions: true,
			onOpenOwningRun,
		});

		await waitFor(() => expect(component.hasPanelActions()).toBe(true));
		expect(screen.queryByRole('button', { name: 'Workflow' })).toBeNull();
		component.requestOwningRun(CANONICAL_CHAT_SURFACE_ID, 'chat-1', 'contactor');
		expect(onOpenOwningRun).not.toHaveBeenCalled();
	});

	it('reports rejected openRelated promises through notifications', async () => {
		const notifications = createNotificationsStore();
		const onOpenOwningRun = vi
			.fn()
			.mockRejectedValue(new Error('Synthetic owning run open failure'));
		render(ConversationWorkspaceEscapeHost, {
			owningRuns: [ownedRun()],
			usePanelActions: true,
			onOpenOwningRun,
			notifications,
		});

		await fireEvent.click(await screen.findByRole('button', { name: 'Workflow' }));
		await waitFor(() =>
			expect(notifications.items.map((item) => item.message)).toContain(
				'Synthetic owning run open failure',
			),
		);
	});
});
