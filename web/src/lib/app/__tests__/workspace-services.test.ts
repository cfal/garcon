import { afterEach, describe, expect, it, vi } from 'vitest';
import { tick } from 'svelte';
import { ApiError } from '$lib/api/client.js';
import { getFileRevision, resolveFileIdentity, saveText } from '$lib/api/files.js';
import { gitProjectInvalidations } from '$lib/git/surface/git-project-invalidation.svelte.js';
import { createAppShellStore } from '$lib/stores/app-shell.svelte.js';
import { createChatSessionsStore } from '$lib/chat/sessions/chat-sessions.svelte.js';
import type { ChatSessionsStoreDeps } from '$lib/chat/sessions/chat-sessions-contract.js';
import { createGhCapabilityStore } from '$lib/git/pull-requests/gh-capability.svelte.js';
import {
	createLocalSettingsStore,
	type LocalSettingsStore,
} from '$lib/stores/local-settings.svelte.js';
import { createModelCatalogStore } from '$lib/agents/model-catalog-store.svelte.js';
import { ExecutorsStore } from '$lib/executors/executors-store.svelte';
import { localExecutor } from '$lib/executors/__tests__/fixtures';
import { createNavigationStore } from '$lib/stores/navigation.js';
import { createNotificationsStore } from '$lib/stores/notifications.svelte.js';
import type { PairedConnectionPort } from '$lib/ws/connection-types.js';
import type { ChatListEntry, ChatListResponse } from '$shared/chat-list';
import { chatListResponse } from '$lib/chat/sessions/__tests__/chat-list-fixtures.js';
import { workflowSidebarRun } from '$lib/workflows/__tests__/workflow-fixtures.js';
import type { ProjectTarget } from '$shared/project-resolution';
import {
	fileSurfaceId,
	workflowRunSurface,
	type WorkspaceWindowId,
} from '$lib/workspace/surface-types.js';
import { createChatBoardInvalidationHub } from '$lib/chat-board/catalog/chat-board-invalidation-hub.js';
import { TicketsInvalidationHub } from '$lib/tickets/catalog/tickets-invalidation-hub.js';
import {
	CANONICAL_FILES_SURFACE_ID,
	CANONICAL_FILES_WINDOW_ID,
} from '$lib/workspace/canonical-layout.js';
import { windowNodeById } from '$lib/workspace/window-tree.js';
import type { FileLocation } from '$lib/files/navigation/file-navigation-store.svelte.js';
import { FILE_SHORTCUT_COMMANDS } from '$lib/workspace/workspace-shortcuts.js';
import { FileSession } from '$lib/files/sessions/__tests__/file-session-fixture.js';
import { DocumentPollingCoordinator } from '$lib/files/persistence/document-polling-coordinator.js';
import type { FileOpenRequest } from '$lib/files/sessions/file-session-registry.svelte.js';
import type { FileDocumentState } from '$lib/files/documents/file-document-state.svelte.js';
import { CodeEditorController } from '$lib/files/editor/code-editor-controller.svelte.js';
import {
	MIN_WINDOW_WIDTH_PX,
	WORKSPACE_RESIZE_BOUND_SAFETY_PX,
} from '$lib/workspace/window-geometry-policy.js';
import {
	createWorkspaceServices,
	resolveConfiguredFilePlacement,
	type WorkspaceServices,
} from '../workspace-services.js';

vi.mock('$lib/api/files.js', async (importOriginal) => {
	const actual = await importOriginal<typeof import('$lib/api/files.js')>();
	return {
		...actual,
		resolveFileIdentity: vi.fn(
			async ({
				projectPath,
				relativePath,
			}: {
				projectPath: string | null;
				relativePath: string;
			}) => ({
				success: true as const,
				identity: {
					type: 'file' as const,
					executorId: 'local',
					canonicalFileRootPath: projectPath ?? '/workspace',
					normalizedRelativePath: relativePath,
				},
			}),
		),
		readText: vi.fn(async ({ filePath }: { filePath: string }) => ({
			content: '',
			path: `/workspace/${filePath}`,
			revision: `v1:${filePath}`,
		})),
		getFileRevision: vi.fn<typeof actual.getFileRevision>(async ({ filePath }) => ({
			status: 'ready',
			revision: `v1:${filePath}`,
		})),
		saveText: vi.fn<typeof actual.saveText>(async ({ projectPath, filePath }) => ({
			success: true,
			path: `${projectPath}/${filePath}`,
			message: 'saved',
			revision: 'v1:saved',
		})),
	};
});

const projectResolutionApiMocks = vi.hoisted(() => ({ resolveProject: vi.fn() }));

vi.mock('$lib/api/project-resolution.js', () => ({
	resolveProject: projectResolutionApiMocks.resolveProject,
}));

const DEFAULT_WINDOW: WorkspaceWindowId = 'window-main';
const OTHER_WINDOW: WorkspaceWindowId = 'window-2';

function makeChatEntry(overrides: Partial<ChatListEntry> = {}): ChatListEntry {
	return {
		id: '1788698026082000',
		parentChatId: null,
		lineage: null,
		agentId: 'codex',
		agentOwnershipEpoch: 'epoch-1',
		model: 'default',
		permissionMode: 'default',
		thinkingMode: 'none',
		agentSettings: { ownerId: 'codex', schemaVersion: 1, values: {} },
		title: 'Project chat',
		projectPath: '/workspace/project',
		orderGroup: 'normal',
		tags: [],
		activity: {
			createdAt: '2026-09-06T00:00:00.000Z',
			lastActivityAt: '2026-09-06T00:00:00.000Z',
			lastReadAt: '2026-09-06T00:00:00.000Z',
		},
		preview: { lastMessage: 'Initial preview' },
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

function assembleWorkspaceServices(
	localSettings: LocalSettingsStore,
	clientId: string | null = 'test-client',
	chatSessions = createChatSessionsStore(),
): {
	services: WorkspaceServices;
	executors: ExecutorsStore;
	ghCapability: ReturnType<typeof createGhCapabilityStore>;
	chatSessions: ReturnType<typeof createChatSessionsStore>;
	notifications: ReturnType<typeof createNotificationsStore>;
} {
	const notifications = createNotificationsStore();
	const ghCapability = createGhCapabilityStore();
	ghCapability.forExecutor('local').hasChecked = true;
	ghCapability.forExecutor('local').available = true;
	const ws = {
		browserPreviewParent: null,
		isConnected: false,
		sendMessage: () => false,
		addMessageConsumer: () => () => undefined,
		onConnectionChange: () => () => undefined,
	} satisfies PairedConnectionPort;
	const executors = new ExecutorsStore();
	executors.applySnapshot([localExecutor]);
	const services = createWorkspaceServices({
		executors,
		localProjectBasePath: () => '/workspace',
		appShell: createAppShellStore(),
		chatBoardInvalidations: createChatBoardInvalidationHub(),
		ticketsInvalidations: new TicketsInvalidationHub(),
		chatSessions,
		ghCapability,
		localSettings,
		modelCatalog: createModelCatalogStore(),
		navigation: createNavigationStore(),
		notifications,
		terminalIdentity: { clientId },
		ws,
		getRouteIdentity: () => '/',
		onTerminalLauncherDismissed: () => {},
		isTerminalLauncherDismissed: () => false,
		workspaceLayoutRaw: null,
	});
	if (clientId) void services.files.initializeRecovery('test-user');
	return { services, executors, ghCapability, chatSessions, notifications };
}

async function openPollingFile(
	services: WorkspaceServices,
	relativePath: string,
	placement?: Pick<FileOpenRequest, 'target' | 'openToSide'>,
) {
	const session = await services.files.open({
		fileRootPath: '/workspace',
		relativePath,
		mode: 'markdown',
		origin: DEFAULT_WINDOW,
		target: { type: 'window', windowId: DEFAULT_WINDOW },
		reason: 'responsive-restore',
		...placement,
	});
	if (!session) throw new Error(`File not opened: ${relativePath}`);
	return session;
}

describe('createWorkspaceServices', () => {
	let services: WorkspaceServices | null = null;
	let rootLocalSettings: LocalSettingsStore | null = null;

	afterEach(() => {
		services?.destroy();
		services = null;
		rootLocalSettings?.destroy();
		rootLocalSettings = null;
		projectResolutionApiMocks.resolveProject.mockReset();
		vi.mocked(saveText).mockClear();
		vi.mocked(getFileRevision).mockClear();
		gitProjectInvalidations.pruneExecutors(new Set());
		vi.restoreAllMocks();
		vi.useRealTimers();
	});

	function fileWorkspace(clientId?: string | null) {
		rootLocalSettings = createLocalSettingsStore();
		const workspace = assembleWorkspaceServices(rootLocalSettings, clientId);
		services = workspace.services;
		vi.spyOn(services.surfaceFrames, 'waitFor').mockResolvedValue({
			element: document.createElement('div'),
			attachRetainedRenderer() {},
			focusPrimary() {},
		});
		return workspace;
	}

	function pollingWorkspace() {
		vi.useFakeTimers();
		return fileWorkspace(null).services;
	}

	it.each([1, 40])(
		'notifies only document visibility changes with %i parked files',
		async (count) => {
			const workspace = pollingWorkspace();
			const first = await openPollingFile(workspace, 'parked-0.md');
			for (let i = 1; i < count; i++) await openPollingFile(workspace, `parked-${i}.md`);
			const shown = await openPollingFile(workspace, 'shown.md');
			const visibility = vi.spyOn(DocumentPollingCoordinator.prototype, 'visibilityChanged');
			const revision = vi.mocked(getFileRevision).mockClear();

			await workspace.coordinator.enterWindowFullscreen(DEFAULT_WINDOW);
			expect(workspace.layout.snapshot.fullscreenWindowId).toBe(DEFAULT_WINDOW);
			expect(visibility).not.toHaveBeenCalled();
			expect(revision).not.toHaveBeenCalled();

			await workspace.coordinator.focusFileSession(first.id);
			expect(visibility.mock.calls).toEqual([[shown.documentId], [first.documentId]]);
			expect(revision.mock.calls.map(([request]) => request.filePath)).toEqual(['parked-0.md']);
			await vi.advanceTimersByTimeAsync(15_000);
			expect(revision.mock.calls.map(([request]) => request.filePath)).toEqual([
				'parked-0.md',
				'parked-0.md',
			]);
		},
	);

	it('keeps a shared document visible until its last presented view closes', async () => {
		const workspace = pollingWorkspace();
		const first = await openPollingFile(workspace, 'shared.md');
		const visibility = vi.spyOn(DocumentPollingCoordinator.prototype, 'visibilityChanged');
		const revision = vi.mocked(getFileRevision).mockClear();
		const dialog = await openPollingFile(workspace, 'shared.md', {
			target: { type: 'dialog' },
			openToSide: true,
		});
		expect(dialog.documentId).toBe(first.documentId);
		await workspace.coordinator.focusSurface('chat-view:window-main');
		expect(visibility).not.toHaveBeenCalled();
		expect(revision).not.toHaveBeenCalled();

		await expect(workspace.coordinator.closeSurface(fileSurfaceId(dialog.id))).resolves.toBe(true);
		expect(workspace.files.get(dialog.id)).toBeNull();
		expect(visibility.mock.calls).toEqual([[first.documentId]]);
		await vi.advanceTimersByTimeAsync(15_000);
		expect(revision).not.toHaveBeenCalled();
		await workspace.coordinator.focusFileSession(first.id);
		expect(revision.mock.calls.map(([request]) => request.filePath)).toEqual(['shared.md']);
	});

	it('polls the mobile presentation and checks the desktop document upon return', async () => {
		const workspace = pollingWorkspace();
		await openPollingFile(workspace, 'desktop.md');
		const dialog = await openPollingFile(workspace, 'dialog.md', { target: { type: 'dialog' } });
		const revision = vi.mocked(getFileRevision).mockClear();

		await workspace.coordinator.enterMobilePresentation();
		expect(workspace.layout.snapshot.mobileActiveSurfaceId).toBe(fileSurfaceId(dialog.id));
		await vi.advanceTimersByTimeAsync(15_000);
		expect(revision.mock.calls.map(([request]) => request.filePath)).toEqual(['dialog.md']);
		await workspace.coordinator.exitMobilePresentation();
		expect(revision.mock.calls.map(([request]) => request.filePath)).toEqual([
			'dialog.md',
			'desktop.md',
		]);
	});

	it('keeps polling the presented document when a new view fails before publication', async () => {
		const workspace = pollingWorkspace();
		const shown = await openPollingFile(workspace, 'shown.md');
		const visibility = vi.spyOn(DocumentPollingCoordinator.prototype, 'visibilityChanged');
		const revision = vi.mocked(getFileRevision).mockClear();
		vi.spyOn(workspace.surfaceFrames, 'beginTransfer').mockImplementationOnce(() => {
			throw new Error('Frame preparation failed');
		});
		await expect(openPollingFile(workspace, 'failed.md')).rejects.toThrow(
			'Frame preparation failed',
		);
		expect(workspace.files.all).toEqual([shown]);
		expect(visibility).not.toHaveBeenCalled();
		await vi.advanceTimersByTimeAsync(15_000);
		expect(revision.mock.calls.map(([request]) => request.filePath)).toEqual(['shown.md']);
	});

	it.each([
		{ root: '/workspace', relativePath: 'notes/todo.md', outcome: 'saved' },
		{ root: '/workspace', relativePath: 'repo-b/src/file.ts', outcome: 'saved' },
		{ root: '/workspace', relativePath: 'repo-b/src/file.ts', outcome: 'unknown' },
		{ root: '/workspace', relativePath: 'repo-b/src/file.ts', outcome: 'aborted' },
		{ root: '/workspace', relativePath: 'repo-b/src/file.ts', outcome: 'saved', hideRepoA: true },
		{ root: '/', relativePath: 'repo-b/src/file.ts', outcome: 'saved' },
		{ root: 'C:/workspace', relativePath: 'repo-b/src/file.ts', outcome: 'saved' },
	])(
		'refreshes all visible Git projects on the saved file host: $root/$relativePath ($outcome)',
		async ({ root, relativePath, outcome, hideRepoA }) => {
			rootLocalSettings = createLocalSettingsStore();
			({ services } = assembleWorkspaceServices(rootLocalSettings));
			const executorId = '22222222-2222-4222-8222-222222222222';
			const session = new FileSession(
				{ executorId, canonicalFileRootPath: root, normalizedRelativePath: relativePath },
				'file-save',
			);
			session.loadedRevision = 'v1:loaded';
			session.document.applyUserEdit('changed');
			vi.spyOn(services.files, 'get').mockReturnValue(session);
			const repoA = `${root === '/' ? '' : root}/repo-a`;
			const repoB = `${root === '/' ? '' : root}/repo-b`;
			const projects = [
				{ executorId, projectPath: repoA, isProcessing: false },
				{ executorId, projectPath: repoB, isProcessing: false },
				{ executorId: 'local', projectPath: repoB, isProcessing: false },
			];
			services.gitQuickSummary.visibleProjects = hideRepoA ? projects.slice(1) : projects;
			const refresh = vi
				.spyOn(services.gitQuickSummary, 'scheduleRefreshFor')
				.mockReturnValue(undefined);
			if (outcome === 'unknown') {
				vi.mocked(saveText).mockRejectedValueOnce(
					new ApiError(502, 'Save unconfirmed', 'FILE_SAVE_OUTCOME_UNKNOWN'),
				);
			} else if (outcome === 'aborted') {
				vi.mocked(saveText).mockRejectedValueOnce(new DOMException('Aborted', 'AbortError'));
			}

			await expect(services.files.save(session.id)).resolves.toBe(outcome === 'saved');
			expect(saveText).toHaveBeenCalledOnce();
			expect(saveText).toHaveBeenCalledWith(
				expect.objectContaining({ executorId, filePath: relativePath }),
				expect.anything(),
			);
			expect(gitProjectInvalidations.version(executorId)).toBeGreaterThan(0);
			expect(gitProjectInvalidations.version('local')).toBe(0);
			expect(refresh.mock.calls).toEqual([
				...(hideRepoA ? [] : [[projects[0], 'invalidation', 100]]),
				[projects[1], 'invalidation', 100],
			]);
		},
	);

	it.each(['known', 'back', 'forward'] as const)(
		'opens %s file locations in the command context window',
		async (action) => {
			rootLocalSettings = createLocalSettingsStore();
			({ services } = assembleWorkspaceServices(rootLocalSettings));
			await services.files.initializeRecovery('test-user');
			const location: FileLocation = {
				key: '["/workspace","first.md"]',
				executorId: 'local',
				canonicalFileRootPath: '/workspace',
				normalizedRelativePath: 'first.md',
				displayPath: 'first.md',
				revision: null,
				line: 1,
				column: 1,
				viewPreference: 'preview',
				timestamp: 1,
			};
			const context = { viewId: null, surfaceId: 'singleton:files' };
			const open = vi.spyOn(services.files, 'open').mockResolvedValue(null);
			if (action === 'known') {
				vi.spyOn(services.commands, 'context').mockReturnValue(context);
				await services.commands.openLocation(location);
			} else {
				const navigation = services.files.navigation!;
				navigation.record(location);
				navigation.record({
					...location,
					key: '["/workspace","second.md"]',
					normalizedRelativePath: 'second.md',
					displayPath: 'second.md',
				});
				if (action === 'forward') {
					navigation.back();
					navigation.completeNavigation(true);
				}
				await services.commands.execute(`file.navigate-${action}`, context);
			}
			expect(open).toHaveBeenCalledWith(expect.objectContaining({ origin: 'window-files' }));
		},
	);

	it.each([true, false])(
		'copies file locations through the clipboard fallback: %s',
		async (copied) => {
			rootLocalSettings = createLocalSettingsStore();
			const assembled = assembleWorkspaceServices(rootLocalSettings);
			services = assembled.services;
			const session = new FileSession(
				{
					executorId: 'local',
					canonicalFileRootPath: '/workspace',
					normalizedRelativePath: 'file.ts',
				},
				'command-copy',
			);
			vi.spyOn(services.files, 'get').mockReturnValue(session);
			vi.spyOn(navigator, 'clipboard', 'get').mockReturnValue(undefined!);
			const descriptor = Object.getOwnPropertyDescriptor(document, 'execCommand');
			const copy = vi.fn(() => {
				expect((document.activeElement as HTMLTextAreaElement).value).toBe('file.ts:1:1');
				return copied;
			});
			Object.defineProperty(document, 'execCommand', { configurable: true, value: copy });
			try {
				await expect(
					services.commands.execute('file.copy-location', {
						viewId: session.id,
						surfaceId: `file:${session.id}`,
					}),
				).resolves.toBe(copied);
				expect(copy).toHaveBeenCalledWith('copy');
				expect(assembled.notifications.items.at(-1)).toMatchObject({
					tone: copied ? 'info' : 'error',
					message: copied ? 'Copied to clipboard' : 'Could not copy file location.',
				});
			} finally {
				if (descriptor) Object.defineProperty(document, 'execCommand', descriptor);
				else Reflect.deleteProperty(document, 'execCommand');
			}
		},
	);

	it('refreshes Files on the mutated host after a Git mutation', async () => {
		rootLocalSettings = createLocalSettingsStore();
		({ services } = assembleWorkspaceServices(rootLocalSettings));
		const executorId = '22222222-2222-4222-8222-222222222222';
		const refreshTree = vi.spyOn(services.singletonSurfaces.files(), 'refreshForExecutorChange');
		const checkDocuments = vi.spyOn(services.files, 'checkExecutorFreshness');
		vi.spyOn(services.gitQuickSummary, 'refreshFor').mockResolvedValue(undefined);

		await services.gitMutations.run({
			executorId,
			surfaceId: 'singleton:git',
			effectiveProjectKey: '/repo',
			projectPath: '/repo',
			execute: async () => undefined,
		});

		expect(refreshTree).toHaveBeenCalledWith(executorId);
		expect(checkDocuments).toHaveBeenCalledWith(executorId);
		expect(gitProjectInvalidations.version(executorId)).toBeGreaterThan(0);
	});

	it('keeps the current file command port and reports chat append outcomes', async () => {
		rootLocalSettings = createLocalSettingsStore();
		const assembled = assembleWorkspaceServices(rootLocalSettings);
		services = assembled.services;
		const session = new FileSession(
			{
				executorId: 'local',
				canonicalFileRootPath: '/workspace',
				normalizedRelativePath: 'file.ts',
			},
			'command-chat',
		);
		vi.spyOn(services.files, 'get').mockReturnValue(session);
		const context = { viewId: session.id, surfaceId: `file:${session.id}` };
		const obsolete = vi.fn(() => 'unavailable' as const);
		const removeObsolete = services.commands.registerFileSurface(session.id, {
			appendToChatDraft: obsolete,
		});
		const append = vi.fn<import('$lib/chat/composer/chat-draft-append.js').ChatDraftAppend>(
			() => 'appended',
		);
		const removeCurrent = services.commands.registerFileSurface(session.id, {
			appendToChatDraft: append,
		});
		removeObsolete();
		expect(services.commands.isEnabled('file.send-to-chat', context)).toBe(true);
		await expect(services.commands.execute('file.send-to-chat', context)).resolves.toBe(true);
		expect(obsolete).not.toHaveBeenCalled();
		expect(append).toHaveBeenCalledWith('`file.ts`');
		expect(assembled.notifications.items.at(-1)?.message).toBe('Added to chat draft.');
		append.mockReturnValue('duplicate');
		await expect(services.commands.execute('file.send-to-chat', context)).resolves.toBe(true);
		expect(assembled.notifications.items.at(-1)?.message).toBe('Already in chat draft.');
		append.mockReturnValue('unavailable');
		await expect(services.commands.execute('file.send-to-chat', context)).resolves.toBe(false);
		expect(assembled.notifications.items.at(-1)).toMatchObject({
			tone: 'error',
			message: 'Open a chat composer first.',
		});
		expect(assembled.notifications.items.filter((item) => item.tone === 'info')).toHaveLength(1);
		removeCurrent();
		expect(services.commands.isEnabled('file.send-to-chat', context)).toBe(false);
	});

	it('disables history commands at boundaries and while opening a target', async () => {
		rootLocalSettings = createLocalSettingsStore();
		({ services } = assembleWorkspaceServices(rootLocalSettings));
		await services.files.initializeRecovery('test-user');
		const navigation = services.files.navigation!;
		expect(services.commands.isEnabled('file.navigate-back')).toBe(false);
		expect(services.commands.isEnabled('file.navigate-forward')).toBe(false);
		const location: FileLocation = {
			key: 'first',
			executorId: 'local',
			canonicalFileRootPath: '/workspace',
			normalizedRelativePath: 'first.ts',
			displayPath: 'first.ts',
			revision: null,
			line: 1,
			column: 1,
			viewPreference: 'source',
			timestamp: 0,
		};
		navigation.record(location);
		navigation.record({ ...location, key: 'second', normalizedRelativePath: 'second.ts' });
		const opened = Promise.withResolvers<null>();
		vi.spyOn(services.files, 'open').mockReturnValue(opened.promise);
		expect(services.commands.isEnabled('file.navigate-back')).toBe(true);
		const pending = services.commands.execute('file.navigate-back');
		expect(services.commands.isEnabled('file.navigate-back')).toBe(false);
		expect(services.commands.isEnabled('file.navigate-forward')).toBe(false);
		opened.resolve(null);
		await pending;
		expect(services.commands.isEnabled('file.navigate-back')).toBe(true);
	});

	const directoryLink: FileOpenRequest = {
		executorId: 'local',
		fileRootPath: '/workspace',
		relativePath: 'alias',
		mode: 'auto',
		origin: DEFAULT_WINDOW,
		reason: 'link',
	};

	function resolveDirectoryOnce(normalizedRelativePath: string) {
		const identity = {
			type: 'directory' as const,
			executorId: 'local',
			canonicalFileRootPath: '/workspace',
			normalizedRelativePath,
		};
		vi.mocked(resolveFileIdentity).mockResolvedValueOnce({ success: true, identity });
		return identity;
	}

	it('opens the canonical directory from a link without creating a document or a view', async () => {
		const { services } = fileWorkspace();
		const identity = resolveDirectoryOnce('actual');
		const open = vi.spyOn(services.coordinator, 'openSingleton').mockResolvedValue();
		const navigate = vi.spyOn(services.singletonSurfaces.files(), 'openDirectory');
		await expect(services.files.open(directoryLink)).resolves.toBeNull();
		expect(services.files.all.length).toBe(0);
		expect(open).toHaveBeenCalledExactlyOnceWith('files');
		expect(navigate).toHaveBeenCalledExactlyOnceWith(identity);
	});

	it('does not reveal a linked directory after the services are destroyed', async () => {
		const current = fileWorkspace().services;
		const attached = Promise.withResolvers<void>();
		const open = vi.spyOn(current.coordinator, 'openSingleton').mockReturnValue(attached.promise);
		resolveDirectoryOnce('actual');
		const pending = current.files.open(directoryLink);
		await vi.waitFor(() => expect(open).toHaveBeenCalledOnce());

		current.destroy();
		services = null;
		attached.resolve();
		await expect(pending).resolves.toBeNull();

		expect(current.singletonSurfaces.filesIfPresent()).toBeNull();
	});

	it('keeps the source dialog open and announces the Files view behind it', async () => {
		vi.useFakeTimers();
		const { services, notifications } = fileWorkspace(null);
		const dialog = await openPollingFile(services, 'report.md', { target: { type: 'dialog' } });
		vi.spyOn(services.coordinator, 'openSingleton').mockResolvedValue();
		resolveDirectoryOnce('');
		await services.files.open({ ...directoryLink, relativePath: '.', origin: 'dialog' });
		expect(services.layout.snapshot.dialogFileSurfaceId).toBe(fileSurfaceId(dialog.id));
		expect(notifications.items).toContainEqual(
			expect.objectContaining({
				tone: 'info',
				message: 'Opened Files in another view. Close this dialog to see it.',
				key: 'file-opened-behind-dialog',
			}),
		);
	});

	it('ignores older directory links and rejects a replaced executor while Files opens', async () => {
		const { services, executors, notifications } = fileWorkspace();
		const attached = Promise.withResolvers<void>();
		const open = vi.spyOn(services.coordinator, 'openSingleton').mockReturnValue(attached.promise);
		const navigate = vi.spyOn(services.singletonSurfaces.files(), 'openDirectory');
		resolveDirectoryOnce('actual');
		resolveDirectoryOnce('actual');
		const older = services.files.open(directoryLink);
		const newer = services.files.open({ ...directoryLink, relativePath: 'actual' });
		await older;
		await vi.waitFor(() => expect(open).toHaveBeenCalledTimes(1));
		executors.applySnapshot([{ ...localExecutor, projectBasePath: '/other' }]);
		attached.resolve();
		await newer;
		expect(navigate).not.toHaveBeenCalled();
		expect(notifications.items).toMatchObject([{ tone: 'error' }]);
	});

	it('queues Reveal after the Files surface opens even before its tree is ready', async () => {
		rootLocalSettings = createLocalSettingsStore();
		({ services } = assembleWorkspaceServices(rootLocalSettings));
		const session = new FileSession(
			{
				executorId: 'local',
				canonicalFileRootPath: '/workspace',
				normalizedRelativePath: 'file.ts',
			},
			'command-reveal',
		);
		vi.spyOn(services.files, 'get').mockReturnValue(session);
		const attached = Promise.withResolvers<void>();
		vi.spyOn(services.coordinator, 'openSingleton').mockReturnValue(attached.promise);
		const controller = services.singletonSurfaces.files();
		const reveal = vi.spyOn(controller, 'revealFile');
		const pending = services.commands.execute('file.reveal-active', {
			viewId: session.id,
			surfaceId: `file:${session.id}`,
		});
		expect(reveal).not.toHaveBeenCalled();
		attached.resolve();
		await pending;
		expect(controller.tree.readyResponse).toBeNull();
		expect(reveal).toHaveBeenCalledWith('/workspace', 'file.ts', 'local');
	});

	it.each(['before-open', 'while-opening'])(
		'reports unavailable Reveal without retargeting Files (%s)',
		async (when) => {
			rootLocalSettings = createLocalSettingsStore();
			const assembled = assembleWorkspaceServices(rootLocalSettings);
			services = assembled.services;
			const session = new FileSession(
				{
					executorId: 'remote',
					canonicalFileRootPath: '/workspace',
					normalizedRelativePath: 'file.ts',
				},
				'command-reveal-unavailable',
			);
			vi.spyOn(services.files, 'get').mockReturnValue(session);
			const available = vi
				.spyOn(session.document, 'executorAvailable', 'get')
				.mockReturnValue(when !== 'before-open');
			const attached = Promise.withResolvers<void>();
			const open = vi
				.spyOn(services.coordinator, 'openSingleton')
				.mockReturnValue(attached.promise);
			const controller = services.singletonSurfaces.files();
			const reveal = vi.spyOn(controller, 'revealFile');
			const pending = services.commands.execute('file.reveal-active', {
				viewId: session.id,
				surfaceId: `file:${session.id}`,
			});
			available.mockReturnValue(false);
			attached.resolve();
			await expect(pending).resolves.toBe(false);
			expect(open).toHaveBeenCalledTimes(when === 'before-open' ? 0 : 1);
			expect(reveal).not.toHaveBeenCalled();
			expect(controller.tree.executorId).toBe('local');
			expect(assembled.notifications.items).toMatchObject([
				{ tone: 'error', message: 'Files are unavailable on this executor.' },
			]);
		},
	);

	it('opens a side view from the command context window', async () => {
		rootLocalSettings = createLocalSettingsStore();
		({ services } = assembleWorkspaceServices(rootLocalSettings));
		const session = new FileSession(
			{
				executorId: 'local',
				canonicalFileRootPath: '/workspace',
				normalizedRelativePath: 'file.ts',
			},
			'command-side',
		);
		vi.spyOn(services.files, 'get').mockReturnValue(session);
		const open = vi.spyOn(services.files, 'openToSide').mockResolvedValue(null);
		await expect(
			services.commands.execute('file.open-to-side', {
				viewId: session.id,
				surfaceId: 'singleton:files',
			}),
		).resolves.toBe(true);
		expect(open).toHaveBeenCalledWith(session.id, 'window-files');
	});

	it('uses the write-admission policy for palette and shortcut Save commands', async () => {
		rootLocalSettings = createLocalSettingsStore();
		({ services } = assembleWorkspaceServices(rootLocalSettings));
		const session = new FileSession(
			{
				executorId: 'local',
				canonicalFileRootPath: '/workspace',
				normalizedRelativePath: 'file.ts',
			},
			'command-save',
		);
		session.rendererMode = 'code';
		session.loading = false;
		session.dirty = true;
		session.loadedRevision = 'v1:loaded';
		vi.spyOn(services.files, 'get').mockReturnValue(session);
		const save = vi.spyOn(services.files, 'save').mockResolvedValue(true);
		const context = { viewId: session.id, surfaceId: `file:${session.id}` };
		expect(services.commands.isEnabled('file.save', context)).toBe(true);
		await expect(services.commands.execute('file.save', context)).resolves.toBe(true);
		expect(save).toHaveBeenCalledOnce();

		for (const guard of [
			{ dirty: false },
			{ loading: true },
			{ refreshing: true },
			{ readOnly: true },
			{ mixedLineEndings: true },
			{ loadedRevision: null },
			{ saving: true },
		] satisfies Partial<FileDocumentState>[]) {
			const original = Object.fromEntries(
				Object.keys(guard).map((key) => [key, Reflect.get(session.document, key)]),
			);
			Object.assign(session.document, guard);
			expect(services.commands.isEnabled('file.save', context), JSON.stringify(guard)).toBe(false);
			await expect(services.commands.execute('file.save', context)).resolves.toBe(false);
			Object.assign(session.document, original);
		}
		expect(save).toHaveBeenCalledOnce();
	});

	it('uses editor admission for every palette and shortcut editor command', async () => {
		rootLocalSettings = createLocalSettingsStore();
		({ services } = assembleWorkspaceServices(rootLocalSettings));
		const session = new FileSession(
			{
				executorId: 'local',
				canonicalFileRootPath: '/workspace',
				normalizedRelativePath: 'file.txt',
			},
			'command-editor',
		);
		session.content = 'local text';
		const controller = new CodeEditorController(session, {
			editorThemeId: 'standard-light',
			wordWrap: false,
			showLineNumbers: true,
			fontSize: 14,
		});
		session.editor = controller;
		vi.spyOn(services.files, 'get').mockReturnValue(session);
		const host = document.createElement('div');
		document.body.append(host);
		const context = { viewId: session.id, surfaceId: `file:${session.id}` };
		const commands = services.commands.commands.filter((command) => command.category === 'Editor');
		try {
			for (const command of commands) expect(command.isEnabled(context)).toBe(false);
			controller.attach(host);
			const run = vi.spyOn(controller, 'run');
			for (const guard of [
				{ readOnly: true },
				{ refreshing: true },
				{ mixedLineEndings: true },
			] satisfies Partial<FileDocumentState>[]) {
				const original = Object.fromEntries(
					Object.keys(guard).map((key) => [key, Reflect.get(session.document, key)]),
				);
				Object.assign(session.document, guard);
				for (const command of commands) {
					const permitted = [
						'editor.find',
						'editor.go-to-line',
						'editor.go-to-matching-bracket',
						'editor.fold',
						'editor.unfold',
						'editor.fold-all',
						'editor.unfold-all',
						'editor.select-next-occurrence',
					].includes(command.id);
					expect(command.isEnabled(context), command.id).toBe(permitted);
					if (!permitted)
						await expect(services.commands.execute(command.id, context)).resolves.toBe(false);
				}
				Object.assign(session.document, original);
			}
			expect(run).not.toHaveBeenCalled();
			for (const saving of [false, true]) {
				session.document.saving = saving;
				for (const command of commands) expect(command.isEnabled(context), command.id).toBe(true);
			}
		} finally {
			controller.dispose();
			session.dispose();
			host.remove();
		}
	});

	it.each([
		['code', 'window-main'],
		['image', 'window-main'],
		['markdown', 'window-2'],
	] as const)('resolves source placement for %s from origin %s', (mode, origin) => {
		localStorage.clear();
		const localSettings = createLocalSettingsStore();

		expect(
			resolveConfiguredFilePlacement(
				localSettings,
				mode,
				origin as WorkspaceWindowId,
				DEFAULT_WINDOW,
			),
		).toEqual({ type: 'window', windowId: origin });

		localSettings.destroy();
	});

	it('resolves fixed placements independent of origin and observes setting changes', () => {
		localStorage.clear();
		const localSettings = createLocalSettingsStore();

		localSettings.set('textEditorOpenPlacement', 'new-window');
		localSettings.set('imageViewerOpenPlacement', 'same-window');
		localSettings.set('markdownViewerOpenPlacement', 'dialog');

		expect(resolveConfiguredFilePlacement(localSettings, 'code', 'dialog', DEFAULT_WINDOW)).toEqual(
			{ type: 'new-window', anchorWindowId: DEFAULT_WINDOW },
		);
		expect(
			resolveConfiguredFilePlacement(localSettings, 'image', OTHER_WINDOW, DEFAULT_WINDOW),
		).toEqual({ type: 'window', windowId: OTHER_WINDOW });
		expect(
			resolveConfiguredFilePlacement(localSettings, 'markdown', OTHER_WINDOW, DEFAULT_WINDOW),
		).toEqual({ type: 'dialog' });

		localSettings.destroy();
	});

	it('falls back to the default window when the origin is not a window', () => {
		localStorage.clear();
		const localSettings = createLocalSettingsStore();

		expect(
			resolveConfiguredFilePlacement(localSettings, 'markdown', 'mobile', DEFAULT_WINDOW),
		).toEqual({ type: 'window', windowId: DEFAULT_WINDOW });
		expect(
			resolveConfiguredFilePlacement(localSettings, 'markdown', 'dialog', DEFAULT_WINDOW),
		).toEqual({ type: 'window', windowId: DEFAULT_WINDOW });

		localSettings.destroy();
	});

	it('connects chat board layout preferences to the root settings', () => {
		rootLocalSettings = createLocalSettingsStore();
		({ services } = assembleWorkspaceServices(rootLocalSettings));
		const board = services.singletonSurfaces.chatBoard();

		board.setItemLayout('compact');
		expect(rootLocalSettings.chatBoardItemLayout).toBe('compact');

		rootLocalSettings.set('chatBoardItemLayout', 'single-line');
		expect(board.itemLayout).toBe('single-line');
	});

	it('assembles the coordinator and keeps root-owned domain bindings reactive', async () => {
		rootLocalSettings = createLocalSettingsStore();
		rootLocalSettings.composerStatusBarGitBranch = false;
		rootLocalSettings.composerStatusBarCommit = false;
		const assembled = assembleWorkspaceServices(rootLocalSettings);
		services = assembled.services;
		const { ghCapability } = assembled;
		await tick();

		expect(services.restore.source).toBe('absent');
		expect(services.coordinator.layout).toBe(services.layout);
		expect(
			windowNodeById(services.layout.snapshot.desktopRoot, DEFAULT_WINDOW)?.tabs.order[0],
		).toBe('chat-view:window-main');
		expect(services.workspaceInteractionGate).toBeDefined();
		expect(services.surfaceFrames).toBeDefined();
		expect(services.shortcuts).toBeDefined();
		const commandIds = services.commands.commands.map((command) => command.id);
		expect(new Set(commandIds).size).toBe(commandIds.length);
		for (const [, commandId] of FILE_SHORTCUT_COMMANDS) {
			expect(commandIds).toContain(commandId);
		}
		expect(services.singletonSurfaces.filesIfPresent()).toBeNull();
		expect(services.commands.knownFileLocations).toEqual([]);
		expect(services.singletonSurfaces.filesIfPresent()).toBeNull();
		expect(services.gitQuickSummary.isEnabled).toBe(false);
		rootLocalSettings.composerStatusBarCommit = true;
		ghCapability.forExecutor('local').available = false;
		await tick();

		expect(services.gitQuickSummary.isEnabled).toBe(true);

		rootLocalSettings.composerStatusBarGitBranch = false;
		rootLocalSettings.composerStatusBarCommit = false;
		await tick();
		expect(services.gitQuickSummary.isEnabled).toBe(false);

		rootLocalSettings.composerStatusBarProjectPath = false;
		await tick();
		expect(services.gitQuickSummary.isEnabled).toBe(false);
	});

	it('assembles before terminal identity is ready without secure-context-only randomUUID', () => {
		const unavailable = vi.spyOn(crypto, 'randomUUID').mockImplementation(() => {
			throw new TypeError('crypto.randomUUID is unavailable');
		});
		try {
			rootLocalSettings = createLocalSettingsStore();
			({ services } = assembleWorkspaceServices(rootLocalSettings, null));
			expect(services.files).toBeDefined();
			expect(unavailable).not.toHaveBeenCalled();
		} finally {
			unavailable.mockRestore();
		}
	});

	it('does not resolve the selected project again for record-only chat updates', async () => {
		projectResolutionApiMocks.resolveProject.mockImplementation(async (target: ProjectTarget) => ({
			target,
			resolution: { kind: 'available' as const, effectiveProjectKey: target.projectPath },
		}));
		rootLocalSettings = createLocalSettingsStore();
		rootLocalSettings.composerStatusBarGitBranch = false;
		rootLocalSettings.composerStatusBarCommit = false;
		const assembled = assembleWorkspaceServices(rootLocalSettings);
		services = assembled.services;
		const entry = makeChatEntry();
		assembled.chatSessions.upsertServerChat(entry);
		assembled.chatSessions.setSelectedChatId(entry.id);
		await vi.waitFor(() => expect(projectResolutionApiMocks.resolveProject).toHaveBeenCalledOnce());
		assembled.chatSessions.patchPreview(entry.id, 'Streaming preview');
		assembled.chatSessions.patchActivity(entry.id, '2026-09-06T00:00:01.000Z');
		assembled.chatSessions.applyProcessingEvent(entry.id, 'running');
		await tick();

		expect(projectResolutionApiMocks.resolveProject).toHaveBeenCalledOnce();
	});

	it('disposes retained project resolution when its chat is removed', async () => {
		let resolutionSignal: AbortSignal | undefined;
		projectResolutionApiMocks.resolveProject.mockImplementation(
			(_target: ProjectTarget, signal: AbortSignal) => {
				resolutionSignal = signal;
				return new Promise((_resolve, reject) => {
					signal.addEventListener(
						'abort',
						() => reject(new DOMException('Aborted', 'AbortError')),
						{ once: true },
					);
				});
			},
		);
		rootLocalSettings = createLocalSettingsStore();
		const assembled = assembleWorkspaceServices(rootLocalSettings);
		services = assembled.services;
		const entry = makeChatEntry();
		assembled.chatSessions.upsertServerChat(entry);
		const lease = services.projectResolution.retain({
			kind: 'chat',
			chatId: entry.id,
			projectPath: entry.projectPath,
		});
		const resolution = lease.resolve();
		await vi.waitFor(() => expect(resolutionSignal).toBeDefined());

		assembled.chatSessions.removeChat(entry.id);
		expect(resolutionSignal?.aborted).toBe(true);
		await resolution;

		expect(lease.snapshot).toEqual({ kind: 'unchecked' });
		lease.release();
	});

	it('renews demanded resolution after an A/B/A binding change in one reactive flush', async () => {
		projectResolutionApiMocks.resolveProject.mockImplementation(async (target: ProjectTarget) => ({
			target,
			resolution: { kind: 'available' as const, effectiveProjectKey: target.projectPath },
		}));
		rootLocalSettings = createLocalSettingsStore();
		const assembled = assembleWorkspaceServices(rootLocalSettings);
		services = assembled.services;
		const entry = makeChatEntry({ projectPath: '/workspace/a' });
		assembled.chatSessions.upsertServerChat(entry);
		assembled.chatSessions.setSelectedChatId(entry.id);
		await vi.waitFor(() => expect(projectResolutionApiMocks.resolveProject).toHaveBeenCalledOnce());

		assembled.chatSessions.patchChat(entry.id, { projectPath: '/workspace/b' });
		assembled.chatSessions.patchChat(entry.id, { projectPath: '/workspace/a' });

		await vi.waitFor(() =>
			expect(projectResolutionApiMocks.resolveProject).toHaveBeenCalledTimes(2),
		);
		expect(
			projectResolutionApiMocks.resolveProject.mock.calls.map(
				([requested]) => requested.projectPath,
			),
		).toEqual(['/workspace/a', '/workspace/a']);
	});

	it('keeps a resolved destination when an old binding requests a metadata refresh', async () => {
		const oldTarget = {
			kind: 'chat',
			chatId: '1788698026082000',
			projectPath: '/workspace/old-project',
		} as const;
		const destination = { ...oldTarget, projectPath: '/workspace/new-project' } as const;
		const oldResult = Promise.withResolvers<never>();
		projectResolutionApiMocks.resolveProject.mockImplementation(
			async (requested: ProjectTarget) => {
				if (requested.projectPath === oldTarget.projectPath) return oldResult.promise;
				return {
					target: requested,
					resolution: {
						kind: 'available' as const,
						effectiveProjectKey: '/real/new-project',
					},
				};
			},
		);
		rootLocalSettings = createLocalSettingsStore();
		const assembled = assembleWorkspaceServices(rootLocalSettings);
		services = assembled.services;
		assembled.chatSessions.upsertServerChat(makeChatEntry({ projectPath: oldTarget.projectPath }));
		const refresh = vi
			.spyOn(assembled.chatSessions, 'quietRefreshChats')
			.mockResolvedValue(undefined);
		const oldLease = services.projectResolution.retain(oldTarget);
		const destinationLease = services.projectResolution.retain(destination);
		const oldPending = oldLease.resolve();
		await destinationLease.resolve();

		oldResult.reject(new ApiError(409, 'changed', 'PROJECT_PATH_CHANGED'));
		await oldPending;

		expect(oldLease.snapshot).toEqual({ kind: 'request-failed', message: 'changed' });
		expect(destinationLease.snapshot).toEqual({
			kind: 'available',
			effectiveProjectKey: '/real/new-project',
		});
		expect(refresh).toHaveBeenCalledOnce();
		oldLease.release();
		destinationLease.release();
	});

	it('skips binding refresh after the declared path has already changed', async () => {
		projectResolutionApiMocks.resolveProject.mockRejectedValue(
			new ApiError(409, 'changed', 'PROJECT_PATH_CHANGED'),
		);
		rootLocalSettings = createLocalSettingsStore();
		const assembled = assembleWorkspaceServices(rootLocalSettings);
		services = assembled.services;
		assembled.chatSessions.upsertServerChat(makeChatEntry({ projectPath: '/workspace/new' }));
		const refresh = vi.spyOn(assembled.chatSessions, 'quietRefreshChats');
		const lease = services.projectResolution.retain({
			kind: 'chat',
			chatId: '1788698026082000',
			projectPath: '/workspace/old',
		});

		await lease.resolve();

		expect(refresh).not.toHaveBeenCalled();
		lease.release();
	});

	it('coalesces binding refreshes while reconciliation is pending', async () => {
		projectResolutionApiMocks.resolveProject.mockRejectedValue(
			new ApiError(409, 'changed', 'PROJECT_PATH_CHANGED'),
		);
		rootLocalSettings = createLocalSettingsStore();
		const assembled = assembleWorkspaceServices(rootLocalSettings);
		services = assembled.services;
		assembled.chatSessions.upsertServerChat(makeChatEntry({ projectPath: '/workspace/project' }));
		const pendingRefresh = Promise.withResolvers<void>();
		const refresh = vi
			.spyOn(assembled.chatSessions, 'quietRefreshChats')
			.mockReturnValue(pendingRefresh.promise);
		const lease = services.projectResolution.retain({
			kind: 'chat',
			chatId: '1788698026082000',
			projectPath: '/workspace/project',
		});

		await lease.resolve();
		await lease.retry();

		expect(refresh).toHaveBeenCalledOnce();
		pendingRefresh.resolve();
		await pendingRefresh.promise;
		lease.release();
	});

	it('reconciles deleted run surfaces only for runs open when an accepted fetch began', async () => {
		const pending = Promise.withResolvers<ChatListResponse>();
		const listChats = vi
			.fn()
			.mockResolvedValueOnce(
				chatListResponse({
					workflowRuns: [workflowSidebarRun('run-existing')],
				}),
			)
			.mockRejectedValueOnce(new Error('Offline'))
			.mockReturnValueOnce(pending.promise);
		const chatSessions = createChatSessionsStore({ listChats });
		rootLocalSettings = createLocalSettingsStore();
		const assembled = assembleWorkspaceServices(rootLocalSettings, 'test-client', chatSessions);
		services = assembled.services;
		vi.spyOn(services.surfaceFrames, 'waitFor').mockResolvedValue({
			element: document.createElement('div'),
			attachRetainedRenderer() {},
			focusPrimary() {},
		});
		const existing = workflowRunSurface('run-existing');
		const openedDuringFetch = workflowRunSurface('run-new');
		await services.coordinator.openWorkflowSurface(existing, 'window-main');
		await chatSessions.refreshChats();
		expect(services.layout.snapshot.surfaces[existing.id]).toBeDefined();
		vi.spyOn(console, 'error').mockImplementation(() => undefined);

		await chatSessions.quietRefreshChats();
		expect(services.layout.snapshot.surfaces[existing.id]).toBeDefined();

		const refreshing = chatSessions.quietRefreshChats();
		await services.coordinator.openWorkflowSurface(openedDuringFetch, 'window-files');
		expect(services.layout.snapshot.surfaces[existing.id]).toBeDefined();
		pending.resolve(chatListResponse());
		await refreshing;
		await vi.waitFor(() => {
			expect(assembled.services.layout.snapshot.surfaces[existing.id]).toBeUndefined();
		});
		expect(services.layout.snapshot.surfaces[openedDuringFetch.id]).toBeDefined();
	});

	it('replaces the last deleted run with an empty Chat view in its window', async () => {
		const listChats = vi
			.fn()
			.mockResolvedValueOnce(chatListResponse({ workflowRuns: [workflowSidebarRun('run-last')] }))
			.mockResolvedValueOnce(chatListResponse());
		const chatSessions = createChatSessionsStore({ listChats });
		rootLocalSettings = createLocalSettingsStore();
		const assembled = assembleWorkspaceServices(rootLocalSettings, 'test-client', chatSessions);
		services = assembled.services;
		vi.spyOn(services.surfaceFrames, 'waitFor').mockResolvedValue({
			element: document.createElement('div'),
			attachRetainedRenderer() {},
			focusPrimary() {},
		});
		await services.coordinator.openWorkflowSurface(workflowRunSurface('run-last'), 'window-main');
		const otherWindow = windowNodeById(
			services.layout.snapshot.desktopRoot,
			CANONICAL_FILES_WINDOW_ID,
		)?.tabs;
		expect(services.layout.snapshot.surfaces['chat-view:window-main']).toBeUndefined();

		await chatSessions.refreshChats();
		expect(services.layout.snapshot.surfaces['workflow-run:run-last']).toBeDefined();
		await chatSessions.quietRefreshChats();
		await vi.waitFor(() =>
			expect(assembled.services.layout.snapshot.surfaces['workflow-run:run-last']).toBeUndefined(),
		);

		expect(services.layout.snapshot.surfaces['chat-view:window-main']).toEqual({
			id: 'chat-view:window-main',
			type: 'chat',
			chatId: null,
		});
		expect(windowNodeById(services.layout.snapshot.desktopRoot, 'window-main')?.tabs).toEqual({
			order: ['chat-view:window-main'],
			activeId: 'chat-view:window-main',
			mru: ['chat-view:window-main'],
		});
		expect(
			windowNodeById(services.layout.snapshot.desktopRoot, CANONICAL_FILES_WINDOW_ID)?.tabs,
		).toEqual(otherWindow);
		expect(otherWindow).toEqual({
			order: [CANONICAL_FILES_SURFACE_ID],
			activeId: CANONICAL_FILES_SURFACE_ID,
			mru: [CANONICAL_FILES_SURFACE_ID],
		});
	});

	async function workspaceWithRuns(listChats: NonNullable<ChatSessionsStoreDeps['listChats']>) {
		const chatSessions = createChatSessionsStore({ listChats });
		rootLocalSettings = createLocalSettingsStore();
		const assembled = assembleWorkspaceServices(rootLocalSettings, 'test-client', chatSessions);
		services = assembled.services;
		vi.spyOn(services.surfaceFrames, 'waitFor').mockResolvedValue({
			element: document.createElement('div'),
			attachRetainedRenderer() {},
			focusPrimary() {},
		});
		services.workflows.setOwner('test-user');
		await chatSessions.refreshChats();
		return { chatSessions, services: assembled.services };
	}

	const liveRuns = () =>
		chatListResponse({
			workflowRuns: [workflowSidebarRun('run-open'), workflowSidebarRun('run-moving')],
		});
	const runsWithoutOpen = () =>
		chatListResponse({ workflowRuns: [workflowSidebarRun('run-moving')] });
	const decision = { choice: 'approved', fields: {} };

	it('keeps an open run tab and unsent decisions through a refresh that reports runs unavailable', async () => {
		const listChats = vi
			.fn()
			.mockResolvedValueOnce(liveRuns())
			.mockResolvedValueOnce(chatListResponse({ workflowRunsAvailable: false }))
			.mockResolvedValueOnce(liveRuns())
			.mockResolvedValueOnce(runsWithoutOpen());
		const { chatSessions, services: workspace } = await workspaceWithRuns(listChats);
		workspace.workflows.reconcileRunSessions(new Set(['run-open']));
		workspace.workflows.run('run-open')?.saveDecisionDraft('op-review-1', decision);
		workspace.workflows.reconcileRunSessions(new Set(['run-moving']));
		workspace.workflows.run('run-moving')?.saveDecisionDraft('op-review-1', decision);
		workspace.workflows.reconcileRunSessions(new Set());
		expect(workspace.workflows.retainedDecisionRunIds()).toEqual(new Set(['run-open', 'run-moving']));
		const open = workflowRunSurface('run-open');
		await workspace.coordinator.openWorkflowSurface(open, 'window-main');
		expect(workspace.workflows.run('run-open')?.decisionDraft('op-review-1')).toEqual(decision);

		await chatSessions.quietRefreshChats();
		expect(chatSessions.workflowRunsAvailable).toBe(false);
		expect(chatSessions.workflowRuns).toEqual([]);
		expect(workspace.layout.snapshot.surfaces[open.id]).toBeDefined();
		expect(workspace.workflows.run('run-open')?.decisionDraft('op-review-1')).toEqual(decision);
		expect(workspace.workflows.retainedDecisionRunIds()).toEqual(new Set(['run-moving']));

		await chatSessions.quietRefreshChats();
		expect(chatSessions.workflowRunsAvailable).toBe(true);
		expect(workspace.layout.snapshot.surfaces[open.id]).toBeDefined();
		expect(workspace.workflows.retainedDecisionRunIds()).toEqual(new Set(['run-moving']));
		workspace.workflows.reconcileRunSessions(new Set(['run-open', 'run-moving']));
		expect(workspace.workflows.run('run-moving')?.decisionDraft('op-review-1')).toEqual(decision);

		await chatSessions.quietRefreshChats();
		await vi.waitFor(() => {
			expect(workspace.layout.snapshot.surfaces[open.id]).toBeUndefined();
		});
	});

	it('closes the tab and drops the unsent decisions of a run deleted while runs are available', async () => {
		const listChats = vi.fn().mockResolvedValueOnce(liveRuns()).mockResolvedValueOnce(runsWithoutOpen());
		const { chatSessions, services: workspace } = await workspaceWithRuns(listChats);
		workspace.workflows.reconcileRunSessions(new Set(['run-open']));
		workspace.workflows.run('run-open')?.saveDecisionDraft('op-review-1', decision);
		workspace.workflows.reconcileRunSessions(new Set(['run-moving']));
		workspace.workflows.run('run-moving')?.saveDecisionDraft('op-review-1', decision);
		workspace.workflows.reconcileRunSessions(new Set());
		const deleted = workflowRunSurface('run-open');
		const kept = workflowRunSurface('run-moving');
		await workspace.coordinator.openWorkflowSurface(deleted, 'window-main');
		await workspace.coordinator.openWorkflowSurface(kept, 'window-files');

		await chatSessions.quietRefreshChats();
		expect(chatSessions.workflowRunsAvailable).toBe(true);
		await vi.waitFor(() => {
			expect(workspace.layout.snapshot.surfaces[deleted.id]).toBeUndefined();
		});
		expect(workspace.layout.snapshot.surfaces[kept.id]).toBeDefined();
		expect(workspace.workflows.run('run-open')).toBeNull();
		expect(workspace.workflows.run('run-moving')?.decisionDraft('op-review-1')).toEqual(decision);
	});

	it('resolves partition bounds from the shared host measurement', async () => {
		rootLocalSettings = createLocalSettingsStore();
		({ services } = assembleWorkspaceServices(rootLocalSettings));
		const hostWidth = 1200;
		services.hostGeometry.size = { width: hostWidth, height: 500 };
		await services.coordinator.openChatInNewWindow('chat-2');
		const root = services.layout.snapshot.desktopRoot;
		if (root.type !== 'partition') throw new Error('Expected partition root');
		const requiredWidth = MIN_WINDOW_WIDTH_PX + WORKSPACE_RESIZE_BOUND_SAFETY_PX;

		expect(services.coordinator.resolvePartitionRatioBounds(root.id)).toEqual({
			min: requiredWidth / (hostWidth * 0.5),
			max: 1 - requiredWidth / hostWidth,
			adjustable: true,
		});
	});

	it('cancels root-owned window drag before a main-inert transition', () => {
		rootLocalSettings = createLocalSettingsStore();
		({ services } = assembleWorkspaceServices(rootLocalSettings));
		services.windowDnd.beginChatDrag('chat-dragged');
		expect(services.windowDnd.isDragging).toBe(true);

		const element = document.createElement('div');
		document.body.append(element);
		let unregister: () => void = () => undefined;
		services.transientLayers.open('main-inert', () => {
			unregister = services!.transientLayers.register({
				id: 'test-dialog',
				kind: 'application-dialog',
				modality: 'main-inert',
				isOpen: () => true,
				element: () => element,
				onEscape: () => true,
				restoreFocus: () => undefined,
			});
		});

		expect(services.windowDnd.isDragging).toBe(false);
		unregister();
		element.remove();
	});
});
