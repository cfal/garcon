import { seedTranscript } from '$lib/chat/transcript/__tests__/transcript-fixture.js';
import { ConversationUiState } from '$lib/chat/conversation/conversation-ui-state.svelte.js';
import { tick } from 'svelte';
import { SvelteMap } from 'svelte/reactivity';
import type { WorkflowSidebarRun } from '$shared/workflow-types';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { ActiveTranscriptState } from '$lib/chat/transcript/active-transcript-state.svelte.js';
import { ChatTranscriptCache } from '$lib/chat/transcript/chat-transcript-cache.svelte.js';
import { ConversationLifecycleState } from '$lib/chat/conversation/conversation-lifecycle-state.svelte.js';
import { AsyncQuestionController, asyncQuestionDraftKey } from '$lib/chat/conversation/async-question-controller.svelte.js';
import type { AsyncQuestionPanelPort } from '$lib/chat/conversation/async-question-context.js';
import { ConversationScrollController } from '$lib/chat/transcript/conversation-scroll-controller.svelte.js';
import type {
	ConversationPanelPresentationPort,
	ConversationPanelRegistration,
} from '$lib/chat/conversation/conversation-panel-registry.svelte.js';
import type { ConversationPanelRestoreTarget } from '$lib/chat/transcript/conversation-panel-restore-target.js';
import type { ConversationPanelActions } from '../conversation-panel-actions.js';
import { ChatSessionsStore } from '$lib/chat/sessions/chat-sessions.svelte.js';
import type { ChatSessionRecord } from '$lib/chat/sessions/chat-session-types.js';
import type { ChatQueueState, PendingPermissionRequest } from '$lib/types/chat.js';
import type { GitQuickSummaryReady } from '$lib/api/git.js';
import type { GitRepositoryClassification } from '$lib/git/surface/git-quick-summary.svelte.js';
import * as m from '$lib/paraglide/messages.js';
import { HIDEABLE_TOOL_GROUPS } from '$lib/stores/local-settings.svelte.js';
import {
	AssistantMessage,
	BashToolUseMessage,
	CodexSubagentToolUseMessage,
	AskUserQuestionToolUseMessage,
	ExitPlanModeToolUseMessage,
	UserMessage,
} from '$shared/chat-types';
import { ExecutorsStore } from '$lib/executors/executors-store.svelte.js';
import { localExecutor, remoteExecutor } from '$lib/executors/__tests__/fixtures.js';
import type { ComposerAvailabilityNoticePresentation } from '$lib/chat/composer/composer-availability.js';
import { ScheduledPromptsStore } from '$lib/scheduling/scheduled-prompts-store.svelte';
import { COMPOSER_STATUS_BAR_DEFAULTS } from '$lib/chat/composer/composer-status-bar.js';
import { composerQuestion, composerQuestionKey } from '$lib/chat/composer/composer-question.js';

let permissions: ConversationUiState;
const sessionBindings = new ChatSessionsStore();
const executors = new ExecutorsStore();
const asyncQuestions = new AsyncQuestionController();

vi.mock('$lib/chat/conversation/async-question-context.js', async (importOriginal) => ({
	...await importOriginal<typeof import('$lib/chat/conversation/async-question-context.js')>(),
	getAsyncQuestionController: () => asyncQuestions,
	setAsyncQuestionPanel: (panel: AsyncQuestionPanelPort) => {
		runtime.questionPanel = panel;
	},
}));

const runtime = vi.hoisted(() => ({
	autoScrollToBottom: false,
	processing: true,
	hiddenToolTypes: [] as readonly string[],
	child: null as ChatSessionRecord | null,
	reduceMotion: false,
	composerStatusBarProjectPath: true,
	composerStatusBarGitBranch: true,
	composerStatusBarCommit: true,
	classification: 'git' as GitRepositoryClassification,
	pathUpdatesSupported: false,
	queue: null as ChatQueueState | null,
	summary: null as GitQuickSummaryReady | null,
	questionPanel: null as AsyncQuestionPanelPort | null,
	workflowRunsMap: null as SvelteMap<string, readonly WorkflowSidebarRun[]> | null,
}));

runtime.workflowRunsMap = new SvelteMap([['current', [] as readonly WorkflowSidebarRun[]]]);

vi.mock('$lib/context', () => ({
	getExecutors: () => executors,
	getAppShell: () => ({ isMobile: false }),
	getScheduledPrompts: () => new ScheduledPromptsStore(),
	getChatSessions: () => ({
		get byId() {
			return {
				...sessionBindings.byId,
				...(runtime.child ? { [runtime.child.id]: runtime.child } : {}),
			};
		},
		childrenByParent: runtime.child ? new Map([[runtime.child.parentChatId, [runtime.child]]]) : new Map(),
		get workflowRuns() {
			return runtime.workflowRunsMap?.get('current') ?? [];
		},
		isChatProcessing: () => runtime.processing,
	}),
	getConversationUi: () => ({
		getExecutionControl: () => (runtime.queue ? { queue: runtime.queue } : null),
		pendingPermissionsFor: (id: string) => permissions.pendingPermissionsFor(id),
	}),
	getGitBranchActions: () => ({
		currentProjectPath: '/project',
		lastError: null,
		refs: [],
		branchSort: { key: 'name', direction: 'asc' },
		showBranchDropdown: false,
		isLoadingBranches: false,
	}),
	getGitQuickSummary: () => ({
		summaryFor: () => runtime.summary,
		lastErrorFor: () => null,
		isRefreshingFor: () => false,
		classificationFor: () => runtime.classification,
	}),
	getLocalSettings: () => ({
		hiddenToolTypes: runtime.hiddenToolTypes,
		autoScrollToBottom: runtime.autoScrollToBottom,
		chatMaxWidth: 'default',
		reduceMotion: runtime.reduceMotion,
		composerStatusBarProjectPath: runtime.composerStatusBarProjectPath,
		composerStatusBarGitBranch: runtime.composerStatusBarGitBranch,
		composerStatusBarCommit: runtime.composerStatusBarCommit,
	}),
	getModelCatalog: () => ({
		forExecutor() {
			return this;
		},
		getAgent: () => ({ executionPolicy: 'conversation' }),
		isValidated: true,
		supportsSteering: () => true,
		supportsUpdateProjectPath: () => runtime.pathUpdatesSupported,
	}),
	getOptionalTransientLayers: () => null,
}));

vi.mock('$lib/components/chat/transcript/ConversationFeed.svelte', async () => ({
	default: (await import('./ConversationPanelFeedStub.svelte')).default,
}));

import ConversationPanel from '../ConversationPanel.svelte';
import { feedActionCapture } from './ConversationPanelFeedStub.svelte';

function chat(): ChatSessionRecord {
	return {
		id: 'chat-1',
		parentChatId: null,
		lineage: null,
		projectPath: '/project',
		orderGroup: 'normal',
		title: 'Chat',
		agentId: 'claude',
		model: 'sonnet',
		permissionMode: 'default',
		thinkingMode: 'none',
		agentSettings: { ownerId: 'claude', schemaVersion: 1, values: {} },
		createdAt: null,
		lastActivityAt: null,
		lastReadAt: null,
		isPinned: false,
		isArchived: false,
		isProcessing: runtime.processing,
		processingPhase: runtime.processing ? 'running' : null,
		isUnread: false,
		activityStatus: null,
		canReloadFromNativeHistory: false,
		status: runtime.processing ? 'running' : 'draft',
		agentOwnershipEpoch: null,
		tags: [],
	};
}

function queue(): ChatQueueState {
	return {
		entries: [
			{
				id: 'queue-1',
				content: 'Queued input',
				kind: 'turn',
				attachments: [],
				revision: 1,
				createdAt: '2026-01-01T00:00:00.000Z',
				updatedAt: '2026-01-01T00:00:00.000Z',
			},
		],
		steeringEntryId: null,
		recentlyDispatched: [],
		pause: null,
		reorderRevision: 0,
	};
}

function gitSummary(): GitQuickSummaryReady {
	return {
		status: 'ready',
		project: '/project',
		branch: 'main',
		hasChanges: true,
		hasUntracked: true,
		diffStats: { additions: 3, deletions: 1 },
	};
}

function makePanel() {
	const transcript = new ActiveTranscriptState(new ChatTranscriptCache({ limit: 50 }));
	transcript.activateChat('chat-1');
	const lifecycle = new ConversationLifecycleState();
	lifecycle.beginTurn('chat-1');
	let presentation: ConversationPanelPresentationPort | null = null;
	let lastRestoreTarget: ConversationPanelRestoreTarget = { kind: 'end' };
	const scroll = new ConversationScrollController({
		getScrollContainer: () => presentation?.getScrollContainer() ?? null,
		getViewport: () => presentation?.getViewport() ?? null,
		getQueueContainer: () => presentation?.getQueueContainer(),
		chatState: transcript,
		getChatId: () => 'chat-1',
	});
	const prepareForInteractionLoss = vi.fn();
	const panel: ConversationPanelRegistration = {
		isPresentationVisible: true,
		surfaceId: 'chat-view:window-panel-test',
		chatId: 'chat-1',
		transcript,
		lifecycle,
		scroll,
		attachPresentation: (port) => {
			presentation = port;
			return () => {
				if (presentation !== port) return;
				lastRestoreTarget = port.captureRestoreTarget() ?? lastRestoreTarget;
				presentation = null;
			};
		},
		captureRestoreTarget: () => {
			lastRestoreTarget = presentation?.captureRestoreTarget() ?? lastRestoreTarget;
			return lastRestoreTarget;
		},
		completeInitialBottomRestore: () => scroll.completeInitialBottomRestore(),
		resumePendingRestore: () => {},
		navigateToTranscriptRow: async () => 'cancelled',
		prepareForInteractionLoss,
		installInitialSnapshot: () => {},
		prepareForHide: () => {
			lastRestoreTarget = presentation?.captureRestoreTarget() ?? lastRestoreTarget;
			return lastRestoreTarget;
		},
		restore: async () => {},
		destroy: () => {},
	};
	return { panel, prepareForInteractionLoss };
}

function seedReviewer(panel: ConversationPanelRegistration) {
	seedTranscript(panel.transcript, panel.chatId, 'view-1', [{
		ordinal: 1,
		message: new CodexSubagentToolUseMessage('2026-01-01T00:00:00Z', 'spawn-1', 'spawn_agent', {
			taskName: 'Reviewer',
		}),
	}], { lastOrdinal: 1, pageOldestOrdinal: 1, nextBeforeOrdinal: null, hasMore: false });
}

function makeActions(): ConversationPanelActions {
	return {
		reload: vi.fn(),
		isDirectAdmissionPending: vi.fn().mockReturnValue(false),
		choiceStatus: vi.fn(),
		answerChoice: vi.fn().mockResolvedValue(true),
		selectDelegate: vi.fn(),
		openOwningRun: vi.fn(),
		decidePermission: vi.fn(),
		exitPlanMode: vi.fn(),
		fork: vi.fn(),
		clearBefore: vi.fn(),
		appendToDraft: vi.fn(),
		generateTitle: vi.fn().mockResolvedValue(undefined),
		interruptQueue: vi.fn().mockResolvedValue(undefined),
		steerQueue: vi.fn().mockResolvedValue(undefined),
		pauseQueue: vi.fn().mockResolvedValue(undefined),
		resumeQueue: vi.fn().mockResolvedValue(undefined),
		reportQueueControlError: vi.fn(),
		editQueue: vi.fn(),
		moveQueue: vi.fn().mockResolvedValue(undefined),
		deleteQueue: vi.fn().mockResolvedValue(undefined),
		stop: vi.fn().mockResolvedValue(undefined),
		openCommit: vi.fn(),
		chooseProjectFolder: vi.fn(),
		toggleBranch: vi.fn().mockResolvedValue(undefined),
		closeBranch: vi.fn(),
		createBranch: vi.fn(),
		switchBranch: vi.fn().mockResolvedValue(undefined),
		searchBranches: vi.fn(),
		sortBranches: vi.fn(),
		closeSwitchBranchDialog: vi.fn(),
	};
}

function permission(permissionOccurrenceId: string, chatId = 'chat-1') {
	return {
		chatId,
		permissionOccurrenceId,
		requestedTool: new BashToolUseMessage('', permissionOccurrenceId, 'true'),
		control: { serverInstanceId: 'server', chatId, runId: 'run', permissionOccurrenceId },
	};
}

function questionPermission(permissionOccurrenceId: string, allowNotes = false) {
	return {
		chatId: 'chat-1',
		permissionOccurrenceId,
		requestedTool: new AskUserQuestionToolUseMessage('2026-01-01T00:00:00Z', 'question-tool', undefined, [
			{
				id: 'mode',
				prompt: 'Which mode?',
				...(allowNotes ? { allowNotes: true } : {}),
				options: [
					{ id: 'fast', label: 'Fast' },
					{ id: 'careful', label: 'Careful' },
				],
			},
		]),
		control: { serverInstanceId: 'server', chatId: 'chat-1', runId: 'run', permissionOccurrenceId },
	};
}

function renderProcessingPanel() {
	const { panel } = makePanel();
	render(ConversationPanel, {
		surfaceId: panel.surfaceId,
		chat: chat(),
		panel,
		isCommandOwner: true,
		ownsComposer: true,
		actions: makeActions(),
	});
	return panel.lifecycle;
}

async function expectProcessing(label: string, interruptible = true) {
	await tick();
	expect(screen.getByText(label + '...')).toBeTruthy();
	const stop = screen.queryByRole<HTMLButtonElement>('button', { name: m.chat_loading_stop() });
	if (interruptible) expect(stop?.disabled).toBe(false);
	else expect(stop).toBeNull();
}

describe('ConversationPanel', () => {
	beforeEach(() => {
		permissions = new ConversationUiState();
	});

	function choicePanel(ownsComposer = true) {
		runtime.processing = false;
		executors.applySnapshot([localExecutor]);
		const { panel } = makePanel();
		seedTranscript(panel.transcript,
			'chat-1',
			'view-choices',
			[
				{
					ordinal: 1,
					message: new AssistantMessage(
						'2026-01-01T00:00:00Z',
						'Which approach do you prefer?\n1. Fast\n2. Careful',
					),
				},
			],
			{ lastOrdinal: 1, pageOldestOrdinal: 1, nextBeforeOrdinal: null, hasMore: false },
		);
		const actions = makeActions();
		const currentChat = chat();
		sessionBindings.byId = { [currentChat.id]: currentChat };
		const rendered = render(ConversationPanel, {
			surfaceId: panel.surfaceId,
			chat: currentChat,
			panel,
			isCommandOwner: true,
			ownsComposer,
			actions,
		});
		return { panel, actions, rendered, currentChat };
	}

	it('places answer choices in the composer dock and dispatches the captured source', async () => {
		const { panel, actions, rendered } = choicePanel();
		expect(rendered.container.querySelector('[data-composer-question-dock]')).not.toBeNull();
		await fireEvent.click(screen.getByRole('button', { name: 'Careful' }));
		const source = composerQuestion(panel.transcript.entries, [], { isProcessing: false, hasLaterMessages: false });
		if (source?.kind !== 'plain') throw new Error('Expected choice source');
		expect(actions.answerChoice).toHaveBeenCalledWith(
			panel.surfaceId,
			'chat-1',
			'view-choices',
			composerQuestionKey(source, 'chat-1', 'view-choices'),
			[{ questionId: source.questions[0].id, selectedOptionIds: ['option-2'] }],
		);
	});

	it('disables choices until the current chat owner is authoritative', async () => {
		const { actions, currentChat } = choicePanel();
		const careful = screen.getByRole('button', { name: 'Careful' });
		const options = careful.closest('fieldset');
		expect(options?.disabled).toBe(false);
		sessionBindings.byId = {};
		await waitFor(() => expect(options?.disabled).toBe(true));
		await fireEvent.click(careful);
		expect(actions.answerChoice).not.toHaveBeenCalled();
		sessionBindings.byId = { [currentChat.id]: currentChat };
		await waitFor(() => expect(options?.disabled).toBe(false));
		await fireEvent.click(careful);
		expect(actions.answerChoice).toHaveBeenCalledOnce();
	});

	it('hides choices in a panel that does not own the composer', () => {
		choicePanel(false);
		expect(screen.queryByRole('button', { name: 'Fast' })).toBeNull();
	});

	it('offers choices when the assistant closes with a separate reminder block', async () => {
		const { panel, actions } = choicePanel();
		seedTranscript(panel.transcript,
			'chat-1',
			'view-choices',
			[
				{
					ordinal: 1,
					message: new AssistantMessage('2026-01-01T00:00:00Z', 'Pick a sample review format.'),
				},
				{
					ordinal: 2,
					message: new AssistantMessage(
						'2026-01-01T00:00:00Z',
						'How would you most like to review a sample?\n- Outline\n- Diagram\n- Example',
					),
				},
				{
					ordinal: 3,
					message: new AssistantMessage(
						'2026-01-01T00:00:00Z',
						'Choose an option above, or type your own answer.',
					),
				},
			],
			{ lastOrdinal: 3, pageOldestOrdinal: 1, nextBeforeOrdinal: null, hasMore: false },
		);
		await waitFor(() => expect(screen.getByRole('button', { name: 'Diagram' })).toBeTruthy());
		await fireEvent.click(screen.getByRole('button', { name: 'Diagram' }));
		const source = composerQuestion(panel.transcript.entries, [], { isProcessing: false, hasLaterMessages: false });
		if (source?.kind !== 'plain') throw new Error('Expected split choice source');
		expect(actions.answerChoice).toHaveBeenCalledWith(
			panel.surfaceId,
			'chat-1',
			'view-choices',
			composerQuestionKey(source, 'chat-1', 'view-choices'),
			[{ questionId: source.questions[0].id, selectedOptionIds: ['option-2'] }],
		);
	});

	it('dismisses choices without changing the transcript', async () => {
		const { panel, actions } = choicePanel();
		await fireEvent.click(screen.getByRole('button', { name: m.chat_async_dismiss_question() }));
		expect(screen.queryByRole('button', { name: 'Fast' })).toBeNull();
		expect(panel.transcript.entries).toHaveLength(1);
		expect(actions.answerChoice).not.toHaveBeenCalled();
	});

	it('keeps custom answers in the existing composer without an extra panel action', () => {
		choicePanel();
		expect(screen.queryByRole('button', { name: 'Write my own answer' })).toBeNull();
		expect(screen.queryByRole('button', { name: m.chat_async_send_answer() })).toBeNull();
	});

	it('disables sending when the selected executor is offline', async () => {
		const { actions } = choicePanel();
		executors.applySnapshot([{ ...localExecutor, availability: 'offline' }]);
		await waitFor(() =>
			expect(screen.getByRole('button', { name: 'Fast' }).closest('fieldset')).toHaveProperty(
				'disabled',
				true,
			),
		);
		await fireEvent.click(screen.getByRole('button', { name: 'Fast' }));
		expect(actions.answerChoice).not.toHaveBeenCalled();
	});

	it('disables card sends while direct admission is pending', async () => {
		const { actions, rendered } = choicePanel();
		vi.mocked(actions.isDirectAdmissionPending).mockReturnValue(true);
		await rendered.rerender({ actions: { ...actions } });
		await fireEvent.click(screen.getByRole('button', { name: 'Fast' }));
		expect(actions.answerChoice).not.toHaveBeenCalled();
	});
	it('retains permission selections and notes when composer ownership remounts the dock', async () => {
		permissions.updatePendingPermissionsForChat('chat-1', [questionPermission('retained', true)]);
		const { rendered, actions } = choicePanel();
		await fireEvent.click(screen.getByRole('button', { name: 'Careful' }));
		await fireEvent.input(screen.getByRole('textbox'), { target: { value: 'Keep this note' } });
		await rendered.rerender({ ownsComposer: false });
		expect(screen.queryByRole('textbox')).toBeNull();
		await rendered.rerender({ ownsComposer: true });
		expect(screen.getByRole('textbox')).toHaveProperty('value', 'Keep this note');
		expect(screen.getByRole('button', { name: 'Careful' }).getAttribute('aria-pressed')).toBe('true');
		expect(actions.decidePermission).not.toHaveBeenCalled();
	});
	it('renders pending structured questions in the dock and submits canonical responses', async () => {
		permissions.updatePendingPermissionsForChat('chat-1', [questionPermission('choice-permission')]);
		const { actions, panel } = choicePanel();
		await fireEvent.click(screen.getByRole('button', { name: 'Careful' }));
		expect(actions.decidePermission).toHaveBeenCalledWith(
			panel.surfaceId,
			'chat-1',
			'choice-permission',
			{
				allow: true,
				response: {
					type: 'ask-user-question-response',
					outcome: 'answered',
					answers: [{ questionId: 'mode', selectedOptionIds: ['careful'] }],
				},
			},
		);
	});


	afterEach(() => {
		cleanup();
		asyncQuestions.prune(new Set());
		runtime.autoScrollToBottom = false;
		runtime.processing = true;
		runtime.hiddenToolTypes = [];
		runtime.child = null;
		sessionBindings.byId = {};
		runtime.reduceMotion = false;
		Object.assign(runtime, COMPOSER_STATUS_BAR_DEFAULTS);
		runtime.classification = 'git';
		runtime.pathUpdatesSupported = false;
		runtime.queue = null;
		runtime.summary = null;
		runtime.questionPanel = null;
		runtime.workflowRunsMap?.set('current', []);
		feedActionCapture.current = null;
		asyncQuestions.prune(new Set());
		executors.applySnapshot([localExecutor]);
		vi.clearAllMocks();
	});

	it('waits until the last matching permission control leaves this chat', async () => {
		const lifecycle = renderProcessingPanel();
		const other = permission('other', 'chat-2');
		permissions.updatePendingPermissionsForChat('chat-2', [other]);
		const unrelated: PendingPermissionRequest[] = [
			{ permissionOccurrenceId: 'plan', requestedTool: new ExitPlanModeToolUseMessage('', 'plan', 'Plan') },
			{ ...other, chatId: 'chat-1' },
			{ ...permission('stale'), permissionOccurrenceId: 'new' },
		];
		permissions.updatePendingPermissionsForChat('chat-1', unrelated);
		await expectProcessing(m.chat_loading_processing());
		const second = permission('second');
		permissions.updatePendingPermissionsForChat('chat-1', [permission('first'), second]);
		await expectProcessing(m.chat_loading_waiting_for_permission());
		permissions.clearPendingPermissionsForChat('chat-2');
		await expectProcessing(m.chat_loading_waiting_for_permission());
		permissions.updatePendingPermissionsForChat('chat-1', [second]);
		await expectProcessing(m.chat_loading_waiting_for_permission());
		permissions.clearPendingPermissionsForChat('chat-1');
		await expectProcessing(m.chat_loading_processing());
		lifecycle.setLoadingStatus(null);
		await expectProcessing(m.chat_loading_thinking());
		permissions.updatePendingPermissionsForChat('chat-1', [permission('third')]);
		await expectProcessing(m.chat_loading_waiting_for_permission());
		permissions.clearPendingPermissionsForChat('chat-1');
		await expectProcessing(m.chat_loading_thinking());
	});

	it('keeps Stop unavailable for a late request and restores waiting after rollback', async () => {
		const lifecycle = renderProcessingPanel();
		const snapshot = lifecycle.beginStopping('chat-1', 'stop');
		await expectProcessing(m.chat_loading_stopping(), false);
		lifecycle.markTurnRunning('chat-1');
		permissions.updatePendingPermissionsForChat('chat-1', [permission('late')]);
		await expectProcessing(m.chat_loading_stopping(), false);
		lifecycle.restoreStopping('chat-1', 'stop', snapshot);
		await expectProcessing(m.chat_loading_waiting_for_permission());
		lifecycle.applyProcessingPhase('chat-1', 'stopping');
		await expectProcessing(m.chat_loading_stopping(), false);
	});

	it('resumes waiting after reconnect only while a control remains', async () => {
		const lifecycle = renderProcessingPanel();
		permissions.updatePendingPermissionsForChat('chat-1', [permission('request')]);
		lifecycle.applyProcessingPhase('chat-1', 'reconnecting');
		await expectProcessing(m.chat_loading_reconnecting());
		lifecycle.applyProcessingPhase('chat-1', 'running');
		await expectProcessing(m.chat_loading_waiting_for_permission());
		lifecycle.applyProcessingPhase('chat-1', 'reconnecting');
		permissions.clearPendingPermissionsForChat('chat-1');
		await expectProcessing(m.chat_loading_reconnecting());
		lifecycle.applyProcessingPhase('chat-1', 'running');
		await expectProcessing(m.chat_loading_processing());
	});

	it('shows only the path for a non-Git project', () => {
		runtime.processing = false;
		runtime.classification = 'non-git';
		const { panel } = makePanel();
		render(ConversationPanel, {
			surfaceId: panel.surfaceId,
			chat: chat(),
			panel,
			isCommandOwner: true,
			ownsComposer: true,
			actions: makeActions(),
		});
		expect(screen.getByRole('button', { name: 'Change project path: /project' })).toBeTruthy();
		expect(screen.queryByRole('button', { name: /Commit/ })).toBeNull();
		expect(screen.getByRole('status').getAttribute('aria-busy')).toBe('false');
	});

	it.each([false, true])(
		'keeps processing and Stop independent of optional items (branch enabled=%s)',
		(enabled) => {
			runtime.composerStatusBarGitBranch = enabled;
			runtime.composerStatusBarCommit = false;
			runtime.summary = gitSummary();
			const { panel } = makePanel();
			render(ConversationPanel, {
				surfaceId: panel.surfaceId,
				chat: chat(),
				panel,
				isCommandOwner: true,
				ownsComposer: true,
				actions: makeActions(),
			});
			expect(screen.getByRole('button', { name: m.chat_loading_stop() })).toBeTruthy();
			expect(screen.queryByRole('button', { name: /Commit/ })).toBeNull();
			expect(screen.queryByRole('button', { name: /Change project path/ })).toBeNull();
		},
	);

	it('keeps the idle tray without a button when there are no agents or optional items', () => {
		runtime.processing = false;
		runtime.composerStatusBarProjectPath = false;
		runtime.composerStatusBarGitBranch = false;
		runtime.composerStatusBarCommit = false;
		runtime.summary = gitSummary();
		const { panel } = makePanel();
		const { container } = render(ConversationPanel, {
			surfaceId: panel.surfaceId,
			chat: chat(),
			panel,
			isCommandOwner: true,
			ownsComposer: true,
			actions: makeActions(),
		});
		const tray = container.querySelector('[data-conversation-panel-status-dock]');
		expect(tray?.querySelector('[data-composer-status-bar="idle"]')).toBeTruthy();
		expect(screen.queryByRole('button', { name: 'Agents' })).toBeNull();
	});

	it('retains counts but disables native jumps when Tasks and plans is hidden', async () => {
		runtime.hiddenToolTypes = HIDEABLE_TOOL_GROUPS.find((group) => group.id === 'tasks')!.toolTypes;
		const { panel } = makePanel();
		seedReviewer(panel);
		runtime.child = { ...chat(), id: 'child', parentChatId: panel.chatId, title: 'Child' };
		const actions = makeActions();
		render(ConversationPanel, {
			surfaceId: panel.surfaceId,
			chat: chat(),
			panel,
			isCommandOwner: true,
			ownsComposer: true,
			actions,
		});
		const trigger = screen.getByRole('button', { name: 'Agents' });
		expect(trigger.title).toBe('2 active · 2 total');
		await fireEvent.click(trigger);
		const row = await screen.findByText('Reviewer');
		expect(row.closest('[data-subagent-id]')?.hasAttribute('disabled')).toBe(true);
		const input = screen.getByRole('combobox');
		await fireEvent.keyDown(input, { key: 'ArrowDown' });
		await fireEvent.keyDown(input, { key: 'Enter' });
		await waitFor(() =>
			expect(actions.selectDelegate).toHaveBeenCalledWith(panel.surfaceId, panel.chatId, 'child'),
		);
	});

	it.each([false, true])('reveals older loaded tools before jumping (view replaced=%s)', async (replaceView) => {
		const { panel } = makePanel();
		seedReviewer(panel);
		const { transcript } = panel;
		const messages = Array.from({ length: 105 }, (_, index) => ({
			ordinal: index + 2,
			message: new AssistantMessage('2026-01-01T00:00:00Z', 'Synthetic response'),
		}));
		expect(transcript.applyMessages(panel.chatId, 'view-1', messages, 2, 106)).toBe('applied');
		expect(transcript.visibleRows).toHaveLength(100);
		const reveal = transcript.revealAllLoadedMessages.bind(transcript);
		const expand = vi.spyOn(transcript, 'revealAllLoadedMessages').mockImplementation(() => {
			reveal();
			if (replaceView) queueMicrotask(() => { transcript.transcriptViewId = 'view-2'; });
		});
		const jump = vi.spyOn(panel.scroll, 'jumpToDomAnchor').mockResolvedValue(true);
		render(ConversationPanel, {
			surfaceId: panel.surfaceId,
			chat: chat(),
			panel,
			isCommandOwner: true,
			ownsComposer: true,
			actions: makeActions(),
		});
		await fireEvent.click(screen.getByRole('button', { name: 'Agents' }));
		await fireEvent.click(await screen.findByText('Reviewer'));
		await tick();
		expect(expand).toHaveBeenCalledOnce();
		expect(transcript.visibleRows).toHaveLength(106);
		if (replaceView) {
			expect(transcript.transcriptViewId).toBe('view-2');
			expect(jump).not.toHaveBeenCalled();
		} else {
			expect(jump).toHaveBeenCalledWith('tool-input-spawn-1');
		}
	});

	it('opens native tools in their visible panel even without command ownership', async () => {
		const { panel } = makePanel();
		seedReviewer(panel);
		let visible = true;
		const source = { ...panel, get isPresentationVisible() { return visible; } };
		const jump = vi.spyOn(panel.scroll, 'jumpToDomAnchor').mockResolvedValue(true);
		const actions = makeActions();
		const rendered = render(ConversationPanel, {
			surfaceId: panel.surfaceId,
			chat: chat(),
			panel: source,
			isCommandOwner: false,
			ownsComposer: false,
			isVisible: false,
			actions,
		});
		expect(rendered.container.querySelector('[data-agents-trigger]')).toBeNull();
		await rendered.rerender({ isVisible: true });
		const trigger = screen.getByRole('button', { name: 'Agents' });
		expect(trigger.title).toBe('1 active · 1 total');
		await fireEvent.click(trigger);
		await fireEvent.click(await screen.findByText('Reviewer'));
		await waitFor(() => expect(jump).toHaveBeenCalledWith('tool-input-spawn-1'));
		await fireEvent.click(trigger);
		const row = await screen.findByText('Reviewer');
		visible = false;
		await fireEvent.click(row);
		expect(jump).toHaveBeenCalledTimes(1);
		expect(actions.selectDelegate).not.toHaveBeenCalled();
	});

	it('retains the path during executor reconnects while disabling mutations and Git controls', async () => {
		runtime.processing = false;
		runtime.summary = gitSummary();
		const { panel } = makePanel();
		const currentChat = chat();
		sessionBindings.byId = { [currentChat.id]: currentChat };
		render(ConversationPanel, {
			surfaceId: panel.surfaceId,
			chat: currentChat,
			panel,
			isCommandOwner: true,
			ownsComposer: true,
			actions: makeActions(),
		});
		const path = screen.getByRole<HTMLButtonElement>('button', {
			name: 'Change project path: /project',
		});
		expect(path.disabled).toBe(false);
		executors.applySnapshot([{ ...localExecutor, availability: 'offline' }]);
		await waitFor(() => expect(path.disabled).toBe(true));
		expect(screen.getByRole('button', { name: 'Change project path: /project' })).toBe(path);
		expect(screen.queryByRole('button', { name: /Commit/ })).toBeNull();
		expect(screen.queryByRole('button', { name: /main/ })).toBeNull();
		executors.applySnapshot([localExecutor]);
		await waitFor(() => expect(path.disabled).toBe(false));
		expect(screen.getByRole('button', { name: /Commit/ })).toBeTruthy();
	});

	it.each(['draft', 'running'] as const)(
		'opens the owning panel project picker for a %s chat',
		async (status) => {
			runtime.processing = false;
			runtime.pathUpdatesSupported = status === 'running';
			runtime.summary = gitSummary();
			const actions = makeActions();
			const { panel } = makePanel();
			const currentChat = { ...chat(), id: 'background-chat', projectPath: '/project/subdirectory', status };
			sessionBindings.byId = { [currentChat.id]: currentChat };
			render(ConversationPanel, {
				surfaceId: panel.surfaceId,
				chat: currentChat,
				panel,
				isCommandOwner: false,
				ownsComposer: false,
				actions,
			});
			await fireEvent.click(
				screen.getByRole('button', { name: 'Change project path: /project/subdirectory' }),
			);
			expect(actions.chooseProjectFolder).toHaveBeenCalledWith(panel.surfaceId, 'background-chat');
		},
	);

	it('disables the project picker for a persisted chat without provider support', () => {
		runtime.processing = false;
		runtime.summary = gitSummary();
		const { panel } = makePanel();
		const currentChat = { ...chat(), status: 'running' as const };
		sessionBindings.byId = { [currentChat.id]: currentChat };
		render(ConversationPanel, {
			surfaceId: panel.surfaceId,
			chat: currentChat,
			panel,
			isCommandOwner: true,
			ownsComposer: true,
			actions: makeActions(),
		});
		expect(
			(screen.getByRole('button', { name: 'Change project path: /project' }) as HTMLButtonElement)
				.disabled,
		).toBe(true);
	});

	it('keeps the presentation attached when its viewport becomes available', async () => {
		const { panel } = makePanel();
		const detach = vi.fn();
		const attach = vi.spyOn(panel, 'attachPresentation').mockImplementation((port) => {
			port.getViewport();
			return detach;
		});
		const rendered = render(ConversationPanel, {
			surfaceId: panel.surfaceId,
			chat: chat(),
			panel,
			isCommandOwner: true,
			ownsComposer: true,
			actions: makeActions(),
		});
		await waitFor(() => expect(attach.mock.calls[0]?.[0].getViewport()).toBeTruthy());
		await fireEvent.click(screen.getByRole('button', { name: 'Replace viewport' }));
		expect(attach).toHaveBeenCalledOnce();
		expect(detach).not.toHaveBeenCalled();
		rendered.unmount();
		expect(detach).toHaveBeenCalledOnce();
	});

	it('passes each simultaneous panel its own executor and project context', async () => {
		const localChat = chat();
		const remoteChat = { ...chat(), id: 'chat-remote', executorId: '22222222-2222-4222-8222-222222222222', projectPath: '/remote/project' };
		const panels = [localChat, remoteChat].map((entry) => render(ConversationPanel, {
			surfaceId: `chat-view:window-${entry.id}`,
			chat: entry,
			panel: makePanel().panel,
			isCommandOwner: entry === localChat,
			ownsComposer: entry === localChat,
			actions: makeActions(),
		}));
		for (const [index, entry] of [localChat, remoteChat].entries()) {
			const feed = panels[index].container.querySelector('[data-conversation-feed-stub]');
			expect(JSON.parse(feed?.getAttribute('data-chat-context') ?? 'null')).toEqual({
				chatId: entry.id,
				executorId: entry.executorId ?? 'local',
				projectPath: entry.projectPath,
				executorBindingAuthoritative: false,
			});
		}
	});

	it('keeps the feed mounted and gates stale file context until the replacement binding arrives', async () => {
		runtime.processing = false;
		const oldExecutor = { ...remoteExecutor, id: '11111111-1111-4111-8111-111111111111' };
		executors.applySnapshot([oldExecutor, remoteExecutor]);
		const { panel } = makePanel();
		const staleChat = {
			...chat(),
			executorId: oldExecutor.id,
			projectPath: '/old-project',
		};
		const rendered = render(ConversationPanel, {
			surfaceId: panel.surfaceId,
			chat: staleChat,
			panel,
			isCommandOwner: true,
			ownsComposer: true,
			actions: makeActions(),
		});
		const feed = rendered.container.querySelector('[data-conversation-feed-stub]')!;
		const readContext = () => JSON.parse(feed.getAttribute('data-chat-context') ?? 'null');
		expect(readContext()).toEqual({
			chatId: staleChat.id,
			executorId: oldExecutor.id,
			projectPath: '/old-project',
			executorBindingAuthoritative: false,
		});
		const pathButton = screen.getByRole<HTMLButtonElement>('button', {
			name: 'Change project path: /old-project',
		});
		expect(pathButton.disabled).toBe(true);

		sessionBindings.byId = {
			[staleChat.id]: {
				...staleChat,
				executorId: remoteExecutor.id,
				projectPath: '/new-project',
			},
		};
		await rendered.rerender({ chat: { ...staleChat } });
		await waitFor(() => expect(readContext()).toEqual({
			chatId: staleChat.id,
			executorId: remoteExecutor.id,
			projectPath: '/new-project',
			executorBindingAuthoritative: true,
		}));
		expect(rendered.container.querySelector('[data-conversation-feed-stub]')).toBe(feed);
		const currentPathButton = screen.getByRole<HTMLButtonElement>('button', {
			name: 'Change project path: /new-project',
		});
		expect(currentPathButton).toBe(pathButton);
		await waitFor(() => expect(currentPathButton.disabled).toBe(false));
	});

	it('blocks captured message mutations during replacement and resumes them with the authoritative agent', async () => {
		const { panel } = makePanel();
		const currentChat = chat();
		const actions = makeActions();
		sessionBindings.byId = { [currentChat.id]: currentChat };
		const rendered = render(ConversationPanel, {
			surfaceId: panel.surfaceId,
			chat: currentChat,
			panel,
			isCommandOwner: true,
			ownsComposer: true,
			actions,
		});
		const feed = rendered.container.querySelector('[data-conversation-feed-stub]')!;
		const actionButton = (name: string) => screen.getByRole<HTMLButtonElement>('button', { name });
		await waitFor(() => {
			expect(feedActionCapture.current?.onForkChat).toBeTypeOf('function');
			expect(feedActionCapture.current?.onClearBefore).toBeTypeOf('function');
			expect(feedActionCapture.current?.onAppendToDraft).toBeTypeOf('function');
			expect(feedActionCapture.current?.onGenerateTitleFromMessage).toBeTypeOf('function');
		});
		const openMenuActions = feedActionCapture.current!;

		sessionBindings.byId = {};
		await waitFor(() => {
			expect(actionButton('Fork').disabled).toBe(true);
			expect(actionButton('Clear before').disabled).toBe(true);
			expect(actionButton('Append draft').disabled).toBe(true);
			expect(actionButton('Generate title').disabled).toBe(true);
		});
		expect(actionButton('Load earlier').disabled).toBe(false);
		openMenuActions.onForkChat?.(7);
		openMenuActions.onClearBefore?.(7);
		openMenuActions.onAppendToDraft?.('Quoted text');
		await openMenuActions.onGenerateTitleFromMessage?.('Title text', 7);
		expect(actions.fork).not.toHaveBeenCalled();
		expect(actions.clearBefore).not.toHaveBeenCalled();
		expect(actions.appendToDraft).not.toHaveBeenCalled();
		expect(actions.generateTitle).not.toHaveBeenCalled();

		const replacementChat = { ...currentChat, agentId: 'codex' as const };
		sessionBindings.byId = { [currentChat.id]: replacementChat };
		await waitFor(() => {
			expect(actionButton('Fork').disabled).toBe(false);
			expect(actionButton('Clear before').disabled).toBe(false);
			expect(actionButton('Append draft').disabled).toBe(false);
			expect(actionButton('Generate title').disabled).toBe(false);
			expect(feed.getAttribute('data-agent-id')).toBe('codex');
		});
		expect(rendered.container.querySelector('[data-conversation-feed-stub]')).toBe(feed);
		await fireEvent.click(actionButton('Fork'));
		await fireEvent.click(actionButton('Clear before'));
		await fireEvent.click(actionButton('Append draft'));
		await fireEvent.click(actionButton('Generate title'));
		expect(actions.fork).toHaveBeenCalledWith(panel.surfaceId, currentChat.id, 7);
		expect(actions.clearBefore).toHaveBeenCalledWith(panel.surfaceId, currentChat.id, 7);
		expect(actions.appendToDraft).toHaveBeenCalledWith(panel.surfaceId, currentChat.id, 'Quoted text');
		expect(actions.generateTitle).toHaveBeenCalledWith(panel.surfaceId, currentChat.id, 'Title text', 7);
	});

	it('scopes the approval feed to the visible chat and current view, not command focus', async () => {
		const { panel } = makePanel();
		const savedChat = { ...chat(), agentOwnershipEpoch: 'owner-1' };
		const setView = (viewId: string) => seedTranscript(panel.transcript, savedChat.id, viewId, [], {
			lastOrdinal: 0,
			pageOldestOrdinal: 0,
			nextBeforeOrdinal: null,
			hasMore: false,
		});
		setView('view-1');
		const props = {
			surfaceId: panel.surfaceId,
			chat: savedChat,
			panel,
			isVisible: true,
			isCommandOwner: false,
			ownsComposer: false,
			actions: makeActions(),
		};
		const rendered = render(ConversationPanel, props);
		const feed = rendered.container.querySelector('[data-conversation-feed-stub]')!;
		const readTarget = () => JSON.parse(feed.getAttribute('data-script-policy-target') ?? 'null');
		const initialTarget = { chatId: savedChat.id, transcriptViewId: 'view-1', agentOwnershipEpoch: 'owner-1' };
		expect(readTarget()).toBeNull();
		expect(feed.getAttribute('data-announcements-enabled')).toBe('false');
		sessionBindings.byId = { [savedChat.id]: savedChat };
		await waitFor(() => expect(readTarget()).toEqual(initialTarget));

		await rendered.rerender({ ...props, isCommandOwner: true });
		expect(rendered.container.querySelector('[data-conversation-feed-stub]')).toBe(feed);
		expect(readTarget()).toEqual(initialTarget);

		await rendered.rerender({ ...props, isVisible: false, isCommandOwner: true });
		expect(readTarget()).toBeNull();
		setView('view-2');
		const replacementChat = { ...savedChat, agentOwnershipEpoch: 'owner-2' };
		sessionBindings.byId = { [savedChat.id]: replacementChat };
		await rendered.rerender({ ...props, chat: replacementChat });
		await waitFor(() => expect(readTarget()).toEqual({ ...initialTarget, transcriptViewId: 'view-2', agentOwnershipEpoch: 'owner-2' }));

		const ownerlessChat = { ...savedChat, agentOwnershipEpoch: null };
		sessionBindings.byId = { [savedChat.id]: ownerlessChat };
		await rendered.rerender({ ...props, chat: ownerlessChat });
		expect(readTarget()).toBeNull();
	});

	it('withholds question replies until the current owner is authoritative without clearing drafts', async () => {
		const { panel } = makePanel();
		const staleChat = { ...chat(), executorId: 'local', agentOwnershipEpoch: 'old-owner' };
		seedTranscript(panel.transcript, staleChat.id, 'view-1', [], {
			lastOrdinal: 0,
			pageOldestOrdinal: 0,
			nextBeforeOrdinal: null,
			hasMore: false,
		});
		executors.applySnapshot([
			{ ...localExecutor, availability: 'offline' },
			remoteExecutor,
		]);
		const rendered = render(ConversationPanel, {
			surfaceId: panel.surfaceId,
			chat: staleChat,
			panel,
			isCommandOwner: true,
			ownsComposer: true,
			actions: makeActions(),
		});
		const feed = rendered.container.querySelector('[data-conversation-feed-stub]')!;
		const port = runtime.questionPanel!;
		expect(port.identity).toMatchObject({
			expectedAgentId: '',
			expectedAgentOwnershipEpoch: '',
		});
		expect(port.canReply(1)).toBe(false);
		expect(port.canSubmit(1)).toBe(false);
		const draftKey = asyncQuestionDraftKey(port.identity, 1, 'question-1');
		asyncQuestions.edit(draftKey, port.identity, {
			selectedQuestionOptions: {},
			questionTextAnswers: { 'question-1': 'Preserve this answer' },
		});

		const replacementChat = {
			...staleChat,
			executorId: remoteExecutor.id,
			agentId: 'codex' as const,
			agentOwnershipEpoch: 'new-owner',
		};
		sessionBindings.byId = { [staleChat.id]: replacementChat };
		await waitFor(() => {
			expect(runtime.questionPanel?.identity).toMatchObject({
				expectedAgentId: 'codex',
				expectedAgentOwnershipEpoch: 'new-owner',
			});
			expect(runtime.questionPanel?.canSubmit(1)).toBe(true);
		});
		expect(asyncQuestions.get(draftKey)?.draft?.questionTextAnswers?.['question-1'])
			.toBe('Preserve this answer');
		expect(rendered.container.querySelector('[data-conversation-feed-stub]')).toBe(feed);
	});

	it('leaves remount scroll restoration to the panel registry', async () => {
		runtime.autoScrollToBottom = true;
		const { panel } = makePanel();
		seedTranscript(panel.transcript,
			'chat-1',
			'view-1',
			[
				{
					ordinal: 1,
					message: new UserMessage('2026-08-31T00:00:00.000Z', 'Existing message'),
				},
			],
			{
				lastOrdinal: 1,
				pageOldestOrdinal: 1,
				nextBeforeOrdinal: null,
				hasMore: false,
			},
		);
		const restoreLatest = vi.spyOn(panel.scroll, 'scrollToLatestAndFill');

		render(ConversationPanel, {
			surfaceId: panel.surfaceId,
			chat: chat(),
			panel,
			isCommandOwner: true,
			ownsComposer: true,
			actions: makeActions(),
		});
		await Promise.resolve();

		expect(restoreLatest).not.toHaveBeenCalled();
	});

	it('retains the feed restore target when the child presentation detaches first', async () => {
		const { panel } = makePanel();
		const rendered = render(ConversationPanel, {
			surfaceId: panel.surfaceId,
			chat: chat(),
			panel,
			isCommandOwner: true,
			ownsComposer: true,
			actions: makeActions(),
		});

		const detach = rendered.container.querySelector<HTMLButtonElement>('[data-detach-feed]');
		if (!detach) throw new Error('Expected feed detach control');
		await fireEvent.click(detach);

		expect(panel.prepareForHide()).toEqual({
			kind: 'row',
			transcriptViewId: 'view-1',
			ordinal: 1,
			viewportOffset: 12,
		});
	});

	it('composes the full feed, queue, status, paging, and fork controls without a composer', async () => {
		runtime.queue = queue();
		const { panel } = makePanel();
		const actions = makeActions();
		const { container } = render(ConversationPanel, {
			surfaceId: panel.surfaceId,
			chat: chat(),
			panel,
			isCommandOwner: true,
			ownsComposer: true,
			actions,
		});

		expect(container.querySelector('[data-conversation-feed-stub]')).toBeTruthy();
		expect(screen.getByRole('button', { name: 'Load earlier' })).toBeTruthy();
		expect(screen.getByRole('button', { name: 'Load later' })).toBeTruthy();
		expect(screen.getByRole('button', { name: 'Fork' })).toBeTruthy();
		expect(screen.getByText('Queued input')).toBeTruthy();
		expect(screen.getByRole('button', { name: m.chat_queue_pause() })).toBeTruthy();
		expect(screen.getByRole('button', { name: m.chat_loading_stop() })).toBeTruthy();
		expect(container.querySelector('[data-prompt-composer]')).toBeNull();

		await fireEvent.click(screen.getByRole('button', { name: m.chat_queue_pause() }));
		expect(actions.pauseQueue).toHaveBeenCalledWith(panel.surfaceId, 'chat-1');
	});

	it('restores reduced-motion processing decoration on the detached status dock', () => {
		runtime.reduceMotion = true;
		const { panel } = makePanel();
		const { container } = render(ConversationPanel, {
			surfaceId: panel.surfaceId,
			chat: chat(),
			panel,
			isCommandOwner: true,
			ownsComposer: true,
			actions: makeActions(),
			composerInsetPx: 96,
		});

		const anchor = container.querySelector('[data-conversation-panel-status-anchor]');
		const spacer = container.querySelector('[data-conversation-panel-composer-spacer]');

		expect(anchor?.className).toContain('composer-thinking-active');
		expect(anchor?.className).toContain('composer-reduce-motion');
		expect(spacer?.getAttribute('style')).toContain('height: 96px');
		expect(
			container
				.querySelector('[data-slot="chat-processing-status"]')
				?.closest('.composer-thinking-active'),
		).toBe(anchor);
	});

	it('separates command ownership from composer inset and announcement ownership', async () => {
		runtime.queue = queue();
		const { panel, prepareForInteractionLoss } = makePanel();
		const actions = makeActions();
		const rendered = render(ConversationPanel, {
			surfaceId: panel.surfaceId,
			chat: chat(),
			panel,
			isCommandOwner: true,
			ownsComposer: true,
			actions,
			composerInsetPx: 96,
		});

		const root = rendered.container.querySelector('[data-conversation-panel]');
		const spacer = rendered.container.querySelector('[data-conversation-panel-composer-spacer]');
		expect(root?.getAttribute('data-conversation-panel-command-owner')).toBe('true');
		expect(root?.getAttribute('data-conversation-panel-composer-anchor')).toBe('true');
		expect(spacer?.getAttribute('style')).toContain('height: 96px');
		expect(
			rendered.container
				.querySelector('[data-announcements-enabled]')
				?.getAttribute('data-announcements-enabled'),
		).toBe('true');

		await rendered.rerender({
			surfaceId: panel.surfaceId,
			chat: chat(),
			panel,
			isCommandOwner: false,
			ownsComposer: true,
			actions,
			composerInsetPx: 96,
		});

		await waitFor(() => expect(prepareForInteractionLoss).toHaveBeenCalled());
		expect(root?.getAttribute('data-conversation-panel-command-owner')).toBeNull();
		expect(root?.getAttribute('data-conversation-panel-composer-anchor')).toBe('true');
		expect(spacer?.getAttribute('style')).toContain('height: 96px');
		expect(rendered.container.querySelector('[data-conversation-feed-stub]')).toBeTruthy();
		expect(screen.getByText('Queued input')).toBeTruthy();
		await fireEvent.click(screen.getByRole('button', { name: m.chat_queue_pause() }));
		expect(actions.pauseQueue).toHaveBeenCalledWith(panel.surfaceId, 'chat-1');

		await rendered.rerender({
			surfaceId: panel.surfaceId,
			chat: chat(),
			panel,
			isCommandOwner: false,
			ownsComposer: false,
			actions,
			composerInsetPx: 96,
		});

		expect(root?.getAttribute('data-conversation-panel-composer-anchor')).toBeNull();
		expect(spacer?.getAttribute('style')).toContain('height: 0px');
		expect(
			rendered.container
				.querySelector('[data-announcements-enabled]')
				?.getAttribute('data-announcements-enabled'),
		).toBe('false');
		const status = rendered.container.querySelector('[data-slot="chat-processing-status"]');
		expect(status?.getAttribute('role')).toBeNull();
		expect(status?.getAttribute('aria-live')).toBe('off');
		expect(screen.getByRole('button', { name: m.chat_loading_stop() })).toBeTruthy();
	});

	it('renders the shared composer status bar and routes its buttons through surface-qualified actions', async () => {
		runtime.processing = false;
		runtime.summary = gitSummary();
		const { panel } = makePanel();
		const actions = makeActions();
		const currentChat = chat();
		sessionBindings.byId = { [currentChat.id]: currentChat };
		render(ConversationPanel, {
			surfaceId: panel.surfaceId,
			chat: currentChat,
			panel,
			isCommandOwner: true,
			ownsComposer: true,
			actions,
		});

		await fireEvent.click(screen.getByRole('button', { name: /Commit/ }));
		expect(actions.openCommit).toHaveBeenCalledWith(panel.surfaceId, 'chat-1');
		await fireEvent.click(screen.getByRole('button', { name: /main/ }));
		expect(actions.toggleBranch).toHaveBeenCalledWith(panel.surfaceId, 'chat-1');
	});

	it.each([false, true])(
		'keeps the notice between the queue and tray (processing=%s)',
		async (processing) => {
			runtime.processing = processing;
			runtime.summary = gitSummary();
			runtime.queue = queue();
			const { panel } = makePanel();
			const composerNotice: ComposerAvailabilityNoticePresentation = {
				chatId: 'chat-1',
				notice: { kind: 'catalog-failed', message: 'Catalog unavailable' },
				onRetryProject: vi.fn(),
				onRetryCatalog: vi.fn(),
			};
			const props = {
				surfaceId: panel.surfaceId,
				chat: chat(),
				panel,
				isCommandOwner: true,
				ownsComposer: true,
				actions: makeActions(),
				composerNotice,
				composerInsetPx: 96,
			};
			sessionBindings.byId = { [props.chat.id]: props.chat };
			const rendered = render(ConversationPanel, props);
			const notice = rendered.container.querySelector('[data-conversation-panel-notice]')!;
			const dock = rendered.container.querySelector('[data-conversation-panel-status-dock]')!;
			const spacer = rendered.container.querySelector('[data-conversation-panel-composer-spacer]')!;
			const queued = screen.getByText('Queued input');
			expect(screen.getByRole('button', { name: /Commit/ })).toBeTruthy();
			expect(notice.compareDocumentPosition(dock) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
			expect(
				queued.compareDocumentPosition(notice) & Node.DOCUMENT_POSITION_FOLLOWING,
			).toBeTruthy();
			expect(notice.classList.contains('pb-11')).toBe(false);
			expect(queued.closest('.pb-14')).toBeNull();
			expect(dock.nextElementSibling).toBe(spacer);
			expect(spacer.getAttribute('style')).toContain('height: 96px');
			await fireEvent.click(screen.getByRole('button', { name: 'Retry' }));
			expect(composerNotice.onRetryCatalog).toHaveBeenCalledOnce();

			await rendered.rerender({ ...props, ownsComposer: false });
			expect(rendered.container.querySelector('[data-conversation-panel-notice]')).toBeNull();
			expect(screen.getByRole('button', { name: /Commit/ })).toBeTruthy();

			await rendered.rerender({
				...props,
				composerNotice: { ...composerNotice, chatId: 'previous-chat' },
			});
			expect(rendered.container.querySelector('[data-conversation-panel-notice]')).toBeNull();

			await rendered.rerender({ ...props, composerNotice: null });
			expect(rendered.container.querySelector('[data-conversation-panel-notice]')).toBeNull();
			expect(queued.closest('.pb-2')).toBeTruthy();
			expect(spacer.getAttribute('style')).toContain('height: 96px');
			expect(screen.getByRole('button', { name: /Commit/ })).toBeTruthy();
		},
	);

	it('derives the Workflow button from ownedChatIds across reparenting and live ownership changes', async () => {
		runtime.processing = false;
		const current = { ...chat(), parentChatId: 'other-parent' };
		sessionBindings.byId = { [current.id]: current };
		runtime.workflowRunsMap?.set('current', [
			workflowRun({
				runId: 'contacting-run',
				links: [{ operationId: 'resume', attempt: 1, chatId: current.id, attemptCount: 1 }],
			}),
			workflowRun({ runId: 'owner-a', ownedChatIds: [current.id] }),
		]);
		const { panel } = makePanel();
		const actions = makeActions();
		render(ConversationPanel, {
			surfaceId: panel.surfaceId,
			chat: current,
			panel,
			isCommandOwner: true,
			ownsComposer: true,
			actions,
		});

		const initial = screen.getByRole('button', { name: 'Workflow' });
		expect(initial.getAttribute('data-owning-run-id')).toBe('owner-a');
		expect(screen.queryByRole('button', { name: 'Agents' })).toBeNull();

		runtime.workflowRunsMap?.set('current', [
			workflowRun({ runId: 'owner-b', ownedChatIds: [current.id] }),
		]);
		await waitFor(() =>
			expect(screen.getByRole('button', { name: 'Workflow' }).getAttribute('data-owning-run-id')).toBe('owner-b'),
		);
		expect(screen.getByRole('button', { name: 'Workflow' })).toBe(initial);

		await fireEvent.click(screen.getByRole('button', { name: 'Workflow' }));
		expect(actions.openOwningRun).toHaveBeenCalledWith(panel.surfaceId, current.id, 'owner-b');
		expect(actions.selectDelegate).not.toHaveBeenCalled();

		runtime.workflowRunsMap?.set('current', [
			workflowRun({
				runId: 'owner-b',
				links: [{ operationId: 'steer', attempt: 1, chatId: current.id, attemptCount: 1 }],
			}),
		]);
		await waitFor(() => expect(screen.queryByRole('button', { name: 'Workflow' })).toBeNull());
	});

	it('shows an owning archived run while hiding Workflow for a missing session chat', () => {
		runtime.processing = false;
		const current = chat();
		sessionBindings.byId = { [current.id]: current };
		runtime.workflowRunsMap?.set('current', [
			workflowRun({ runId: 'archived-run', isArchived: true, ownedChatIds: [current.id] }),
		]);
		const { panel } = makePanel();
		const first = render(ConversationPanel, {
			surfaceId: panel.surfaceId,
			chat: current,
			panel,
			isCommandOwner: true,
			ownsComposer: true,
			actions: makeActions(),
		});
		expect(screen.getByRole('button', { name: 'Workflow' }).getAttribute('data-owning-run-id')).toBe('archived-run');
		first.unmount();

		sessionBindings.byId = {};
		render(ConversationPanel, {
			surfaceId: panel.surfaceId,
			chat: current,
			panel,
			isCommandOwner: true,
			ownsComposer: true,
			actions: makeActions(),
		});
		expect(screen.queryByRole('button', { name: 'Workflow' })).toBeNull();
	});

	it('omits the Workflow tray button for chats only contacted through run links', () => {
		runtime.processing = false;
		const current = chat();
		sessionBindings.byId = { [current.id]: current };
		runtime.child = { ...chat(), id: 'child-only', parentChatId: current.id, title: 'Child' };
		runtime.workflowRunsMap?.set('current', [
			workflowRun({
				runId: 'contactor-run',
				childChatIds: [],
				ownedChatIds: [],
				links: [{ operationId: 'steer', attempt: 1, chatId: current.id, attemptCount: 1, active: true }],
			}),
		]);
		const { panel } = makePanel();
		render(ConversationPanel, {
			surfaceId: panel.surfaceId,
			chat: current,
			panel,
			isCommandOwner: true,
			ownsComposer: true,
			actions: makeActions(),
		});
		expect(screen.getByRole('button', { name: 'Agents' })).toBeTruthy();
		expect(screen.queryByRole('button', { name: 'Workflow' })).toBeNull();
		expect(document.querySelector('[data-owning-run-trigger]')).toBeNull();
	});

	it('keeps Agents and Workflow both accessible when a chat has both', async () => {
		runtime.processing = false;
		const current = chat();
		sessionBindings.byId = { [current.id]: current };
		runtime.child = { ...chat(), id: 'child-1', parentChatId: current.id, title: 'Child' };
		runtime.workflowRunsMap?.set('current', [
			workflowRun({ runId: 'owning-run', ownedChatIds: [current.id] }),
		]);
		const { panel } = makePanel();
		const actions = makeActions();
		render(ConversationPanel, {
			surfaceId: panel.surfaceId,
			chat: current,
			panel,
			isCommandOwner: true,
			ownsComposer: true,
			actions,
		});

		const agents = screen.getByRole('button', { name: 'Agents' });
		const workflow = screen.getByRole('button', { name: 'Workflow' });
		expect(agents.isConnected).toBe(true);
		expect(workflow.getAttribute('data-owning-run-id')).toBe('owning-run');

		await fireEvent.click(workflow);
		expect(actions.openOwningRun).toHaveBeenCalledWith(panel.surfaceId, current.id, 'owning-run');
		expect(actions.selectDelegate).not.toHaveBeenCalled();
		expect(screen.queryByRole('combobox')).toBeNull();

		await fireEvent.click(agents);
		expect(await screen.findByRole('combobox')).toBeTruthy();
		expect(actions.openOwningRun).toHaveBeenCalledOnce();
	});

	it('tolerates actions without an openOwningRun handler', async () => {
		runtime.processing = false;
		const current = chat();
		sessionBindings.byId = { [current.id]: current };
		runtime.workflowRunsMap?.set('current', [
			workflowRun({ runId: 'owning-run', ownedChatIds: [current.id] }),
		]);
		const { panel } = makePanel();
		const actions = makeActions();
		delete actions.openOwningRun;
		render(ConversationPanel, {
			surfaceId: panel.surfaceId,
			chat: current,
			panel,
			isCommandOwner: true,
			ownsComposer: true,
			actions,
		});
		await fireEvent.click(screen.getByRole('button', { name: 'Workflow' }));
		expect(actions.selectDelegate).not.toHaveBeenCalled();
	});
});

function workflowRun(overrides: Partial<WorkflowSidebarRun> = {}): WorkflowSidebarRun {
	return {
		runId: 'run-a',
		name: 'Run A',
		status: 'running',
		origin: { kind: 'manual' },
		updatedAt: '2026-01-02T00:00:00.000Z',
		journalVersion: 1,
		attention: { running: 0, awaitingDecision: 0, failed: 0, unknown: 0, budgetLimited: 0 },
		hasUnresolvedAttempts: false,
		links: [],
		linksTruncated: false,
		projectPath: '/project',
		executorId: 'local',
		childChatIds: [],
		ownedChatIds: [],
		isArchived: false,
		isPinned: false,
		...overrides,
	};
}
