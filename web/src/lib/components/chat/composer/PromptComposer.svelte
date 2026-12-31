<script lang="ts">
	import { onMount, onDestroy, tick, untrack } from 'svelte';
	import { doesCatalogBlockSubmission, resolveSubmissionReadiness, resolveSubmissionSelection } from '$lib/chat/conversation/submission-readiness.js';
	import ComposerInputSurface from './ComposerInputSurface.svelte';
	import { PromptComposerMarkdownController } from './prompt-composer-markdown-controller.js';
	import FileMentionMenu from './FileMentionMenu.svelte';
	import SlashCommandMenu from './SlashCommandMenu.svelte';
	import { ComposerLoadingIndicator } from './composer-loading-indicator.svelte.js';
	import ComposerBottomBar from './ComposerBottomBar.svelte';
	import ComposerAttachmentList from './ComposerAttachmentList.svelte';
	import { isCustomProviderSelectionAvailable } from '$lib/agents/provider-selection.js';
	import {
		resolveComposerAvailabilityNotice,
		type ComposerAvailabilityNoticePresentation,
	} from '$lib/chat/composer/composer-availability.js';
	import PromptComposerEditor from './PromptComposerEditor.svelte';
	import ComposerSnippetPalette from './ComposerSnippetPalette.svelte';
	import AttachedPreambleChips from './AttachedPreambleChips.svelte';
	import { ComposerPreambles } from './composer-preambles.svelte.js';
	import {
		getComposerState,
		getLocalSettings,
		getChatSessions,
		getAppShell,
		getModelCatalog,
		getExecutors,
		getAgentState,
		getNotifications,
		getPreambles,
		getSnippets,
		getTransientLayers,
		getWorkspaceShortcuts,
		getProjectResolution,
	} from '$lib/context';
	import {
		chatAttachmentAccept,
		hasChatAttachmentSupport,
		ImageAttachmentState,
		isSupportedChatAttachment,
	} from '$lib/chat/composer/image-attachment.svelte.js';
	import {
		resolveComposerKeydownAction,
		type ComposerEnterAction,
	} from '$lib/chat/composer/composer-shortcuts.js';
	import { ComposerSnippetController } from '$lib/chat/composer/composer-snippet-controller.js';
	import { attachProcessingPulse } from '$lib/chat/sessions/processing-pulse.js';
	import { isChatProcessing } from '$lib/chat/sessions/chat-processing.js';
	import { PromptComposerUiState } from './prompt-composer-state.svelte';
	import {
		buildPermissionOptions,
		buildThinkingOptions,
	} from '$lib/chat/composer/composer-controls.js';
	import {
		CHAT_DOCK_SHELL_BASE_CLASS,
		CHAT_DOCK_SURFACE_CLASS,
		CHAT_MAX_WIDTH_COMPOSER_SPACING_CLASS,
		CHAT_MAX_WIDTH_DOCK_SHELL_CLASS,
		chatDockFrameClass,
	} from '$lib/chat/conversation/chat-max-width.js';
	import { applyFileMention, findFileMentionTrigger } from '$lib/chat/composer/file-mentions.js';
	import {
		applySlashCommand,
		findSlashCommandTrigger,
		chatCommandTarget,
		parseSnippetCommand,
	} from '$lib/chat/composer/slash-commands.js';
	import { cn } from '$lib/utils/cn';
	import * as m from '$lib/paraglide/messages.js';
	import { ANY_FILE_ATTACHMENT_MIME_TYPE } from '$shared/attachments';
	import { activeComposerModel } from './active-composer-model.svelte';
	import { acceptsMarkdownInput } from '$lib/chat/composer/markdown-input.js';
	import { transientLayerAttachment } from '$lib/workspace/transient-layer-action.js';
	import { allocateTransientLayerId } from '$lib/workspace/transient-layer-id.js';
	import ResendCandidateChips from './ResendCandidateChips.svelte';
	import PendingAgentSwitchNotice from './PendingAgentSwitchNotice.svelte';
	import { PromptComposerAttachmentController } from './prompt-composer-attachment-controller.js';
	import { createPromptComposerRefinementController } from './prompt-composer-refinement-controller.js';
	import { PromptComposerFocusDelivery } from './prompt-composer-focus-delivery.svelte.js';
	import { PromptComposerProjectState } from './prompt-composer-project-state.svelte.js';
	import type { PromptComposerProps } from './prompt-composer-props.js';
	import { PromptComposerRecallController } from './prompt-composer-recall-controller';
	import { NativeComposerInteraction } from './prompt-composer-native-keyboard.svelte.js';
	let {
		onsubmit,
		onSteerPreferredSubmit,
		onModelChange,
		onExecutorChange,
		onPermissionModeChange,
		transcriptViewId,
		scriptPermission,
		onThinkingModeChange,
		onAgentSettingChange,
		resendCandidates = [],
		recallPrompts = [],
		recallIdentity = null,
		onExcludeResendCandidate,
		directAdmissionPending = false,
		pendingAgentSwitchLabel = null,
		onCancelPendingAgentSwitch,
		executionSettingsLocked = false,
		inheritsQueuedOwner = false,
		hasPendingHandoff = false,
		restoringQueuedSettings = false,
		requiresQueuedSubmission = false,
		isVisible = true,
		isPresented: isPresentedOverride,
		composerEditorOpenRequestId = 0,
		onChooseProjectFolder,
		onAvailabilityNoticeChange,
	}: PromptComposerProps = $props();
	const isPresented = $derived(isPresentedOverride ?? isVisible);
	const composerState = getComposerState();
	const agentState = getAgentState();
	const localSettings = getLocalSettings();
	const sessions = getChatSessions();
	const appShell = getAppShell();
	const rootModelCatalog = getModelCatalog();
	const executors = getExecutors();
	const activeModel = activeComposerModel();
	const modelCatalog = $derived(rootModelCatalog.forExecutor(agentState.executorId));
	const chatCatalog = $derived(sessions.selectedChat?.status === 'running'
		? rootModelCatalog.forExecutor(sessions.selectedChat.executorId) : modelCatalog);
	const executionAgent = $derived(modelCatalog.getAgent(agentState.agentId));
	const conversationInput = $derived(Boolean(executionAgent && executionAgent.executionPolicy !== 'literal'));
	const executionKey = $derived(JSON.stringify([agentState.executorId, agentState.agentId, executionAgent?.executionPolicy]));
	const markdownInput = $derived(acceptsMarkdownInput(executionAgent, agentState.model));
	const attachmentError = $derived(
		executionAgent && composerState.images.some(file => !isSupportedChatAttachment(file, attachmentSupport))
			? m.chat_composer_remove_attachments({ agent: executionAgent.label })
			: null,
	);
	const { submissionSelection, submissionExecutorId, submissionCatalog } = $derived.by(() => {
		const chat = sessions.selectedChat;
		const submissionSelection = chat
			? resolveSubmissionSelection(chat, agentState, commandTarget, sessions.startupByChatId[chat.id])
			: agentState;
		const submissionExecutorId = submissionSelection.executorId ?? 'local';
		return { submissionSelection, submissionExecutorId, submissionCatalog: rootModelCatalog.forExecutor(submissionExecutorId) };
	});
	const providerAvailable = $derived(isCustomProviderSelectionAvailable(submissionCatalog, submissionSelection));
	const submissionAgent = $derived(submissionCatalog.getAgent(submissionSelection.agentId ?? ''));
	const filesAvailable = $derived(executors.filesAvailable(agentState.executorId));
	let refreshed = new Map<typeof modelCatalog, string>();
	$effect(() => {
		const chatId = sessions.selectedChatId;
		const previous = refreshed;
		refreshed = new Map();
		if (!chatId) return;
		for (const catalog of new Set([chatCatalog, modelCatalog, submissionCatalog])) {
			if (!executors.isReady(catalog.executorId)) continue;
			const key = chatId + ':' + catalog.version;
			refreshed.set(catalog, key);
			if (previous.get(catalog) !== key) untrack(() => void catalog.refreshIfStale());
		}
	});
	const notifications = getNotifications();
	const preambles = getPreambles();
	const snippets = getSnippets();
	const transientLayers = getTransientLayers();
	const workspaceShortcuts = getWorkspaceShortcuts();
	const projectResolution = getProjectResolution();
	const ui = new PromptComposerUiState();
	const formattedDraft = $derived.by(() =>
		ui.formattedDraft &&
		(ui.formattedDraft.source === composerState.inputText ||
			(sessions.selectedChatId !== null &&
				ui.previousChatId !== sessions.selectedChatId &&
				canFormat &&
				markdownInput &&
				localSettings.composerInputMode === 'formatted'))
			? ui.formattedDraft
			: null,
	);
	const markdown = new PromptComposerMarkdownController({
		ui,
		composer: composerState,
		get chatId() {
			return sessions.selectedChatId;
		},
		get textarea() {
			return textarea;
		},
		get canFormat() {
			return canFormat;
		},
		get sourcePaletteOpen() {
			return fileMenuVisible || slashMenuVisible || ui.snippetPalette.isOpen;
		},
		get acceptsMarkdown() { return markdownInput; },
		get preferredMode() { return localSettings.composerInputMode; },
		get interactionGeneration() {
			return workspaceShortcuts.userInteractionGeneration;
		},
		get snippetTrigger() { return conversationInput ? localSettings.snippetTrigger : ''; },
		onChange: updateDraft,
		onSourceCaret: updateTriggers,
		onUnavailable() {
			notifications.error(m.chat_composer_format_unavailable());
		},
	});
	const promptRecall = new PromptComposerRecallController({
		getIdentity: () => recallIdentity,
		getPrompts: () => recallPrompts,
		getText: () => composerState.inputText,
		getTextarea: () => textarea,
		canRecall: () => !isDisabled && isVisible,
		setText: updateDraft,
	});
	$effect(() => {
		void recallIdentity;
		promptRecall.reset();
	});
	const snippetExpansion = new ComposerSnippetController({
		snippets,
		preambles,
		notifications,
		getExecutionKey: () => executionKey,
		isConversationInput: () => conversationInput,
		isTransformPending: (): boolean => promptTransformPending,
		getText: () => composerState.inputText,
		getSelection: () =>
			textarea ? { start: textarea.selectionStart, end: textarea.selectionEnd } : null,
		hasProjectPath: () => Boolean(projectState.target?.projectPath.trim()),
		getLocalChatId: () => sessions.selectedChat?.id ?? '',
		buildServerContext: () => {
			const operation = projectState.snippetContext();
			return { requestContext: operation.context, prepared: operation };
		},
		matchesServerContext: (prepared, response) =>
			projectState.matchesSnippetContext(prepared, response),
		beforeExpand: () => {
			ui.closeSlashMenu();
			ui.closeFileMenu();
			composerState.isDragActive = false;
		},
		onExpanded: async (text, caret) => {
			updateDraft(text);
			ui.closeSlashMenu();
			await settleComposerAfterSnippet(caret);
		},
		onSettled: () => settleComposerAfterSnippet(),
	});
	const snippetExpansionLayer = transientLayerAttachment({
		registry: transientLayers,
		id: allocateTransientLayerId('snippet-expansion'),
		kind: 'prompt-transform',
		modality: 'nonmodal',
		onEscape: () => {
			snippetExpansion.cancel();
			return true;
		},
		restoreFocus: returnComposerFocus,
	});

	let textarea: HTMLTextAreaElement | undefined = $state();
	let expandedEditor: { open: () => boolean } | undefined = $state();
	let destroyed = false;
	let fileMentionMenu: { handleKeyDown: (event: KeyboardEvent) => boolean } | undefined = $state();
	let slashCommandMenu: { handleKeyDown: (event: KeyboardEvent) => boolean } | undefined = $state();
	let handledDraftAppendRequestId = 0;
	const focusDelivery = new PromptComposerFocusDelivery({
		get selectedChatId() { return sessions.selectedChatId; },
		get disabled() { return isDisabled; },
		get visible() { return isVisible; },
		get target() { return formattedDraft ? ui.formattedTarget : textarea; },
		userInteractionGeneration: () => workspaceShortcuts.userInteractionGeneration,
		drawerFocusBlocked: () => appShell.sidebarOpen || transientLayers.makesMainInert,
	});
	const snippetContextHint = $derived(
		sessions.selectedChat?.projectPath.trim() ? null : m.snippets_palette_context_hint(),
	);
	const projectState = new PromptComposerProjectState({
		get selectedChat() {
			return sessions.selectedChat;
		},
		get completionDemand() {
			return (filesAvailable && ui.showFileMenu) || ui.showSlashMenu;
		},
		projectResolution,
		get executionTarget() {
			return {
				executorId: agentState.executorId,
				projectPath: agentState.projectPath || sessions.selectedChat?.projectPath || '',
			};
		},
	});
	const selectedProjectTarget = $derived(projectState.target);
	const snippetInteractionKey = $derived(projectState.snippetInteractionKey);
	const selectedProjectResolution = $derived(projectState.snapshot);
	const submissionProject = $derived((selectedProjectTarget?.executorId ?? 'local') === submissionExecutorId ? selectedProjectTarget : null);
	const noticeSnapshot = $derived(projectState.noticeSnapshot);
	const projectPending = $derived(Boolean(selectedProjectTarget &&
		(selectedProjectResolution.kind === 'unchecked' || selectedProjectResolution.kind === 'resolving')));
	const projectBlocked = $derived(noticeSnapshot.kind === 'unavailable' || noticeSnapshot.kind === 'request-failed');
	const fileMenuVisible = $derived(isVisible && conversationInput && filesAvailable && ui.showFileMenu && !projectBlocked);
	const slashMenuVisible = $derived(
		isVisible && Boolean(executionAgent) && ui.showSlashMenu && (!conversationInput || executors.isReady(agentState.executorId)) && !projectBlocked,
	);
	const completionProjectPath = $derived(projectState.completionProjectPath);
	const canChooseProjectFolder = $derived(
		Boolean(
			onChooseProjectFolder &&
			sessions.selectedChat &&
			(sessions.selectedChat.status === 'draft' ||
				(selectedProjectTarget?.kind === 'chat' &&
					chatCatalog.supportsUpdateProjectPath(sessions.selectedChat.agentId))),
		),
	);
	onMount(() => {
		tick().then(() => focusDelivery.requestCurrentChat());
		return nativeInteraction.subscribe(window);
	});

	const promptRefinement = createPromptComposerRefinementController({
		get executionKey() { return executionKey; },
		composer: composerState,
		sessions,
		notifications,
		ui,
		transientLayers,
		get textarea() {
			return textarea;
		},
		get visible() {
			return isVisible;
		},
		get presented() {
			return isPresented;
		},
		get startBlocked() {
			return isDisabled || directAdmissionPending || snippetExpansion.pending || ui.formattedPastePending;
		},
	});
	const promptTransformPending = $derived(snippetExpansion.pending || promptRefinement.pending || ui.formattedPastePending);
	$effect(() => {
		executionKey;
		return () => {
			snippetExpansion.cancel();
			promptRefinement.abort();
		};
	});
	const attachmentController = new PromptComposerAttachmentController({
		composer: composerState,
		get attachmentInputBlocked() {
			return !isPresented || isDisabled || promptRefinement.pending;
		},
		get attachmentPickerBlocked() {
			return !isPresented || isDisabled || promptTransformPending;
		},
		get attachmentSupport() {
			return attachmentSupport;
		},
		onAttachmentInput: () => snippetExpansion.cancel(),
	});
	ui.previousChatId = sessions.selectedChatId;
	let previousSnippetProjectPath = sessions.selectedChat?.projectPath ?? null;

	$effect(() => {
		const request = composerState.draftAppendRequest;
		untrack(() => {
			if (request?.chatId === sessions.selectedChatId) markdown.reset();
		});
	});
	$effect(() => {
		markdownInput;
		untrack(() => markdown.inputFormatChanged());
	});
	$effect(() => {
		if (ui.formattedDraft && !formattedDraft)
			untrack(() => markdown.replaceWithSourcePreservingFocus());
	});
	$effect(() => {
		const restored = composerState.draftRestoreRequest?.chatId === sessions.selectedChatId;
		canFormat;
		localSettings.composerInputMode;
		if (restored && markdownInput) untrack(() => markdown.restore());
	});

	$effect(() => {
		const projectPath = sessions.selectedChat?.projectPath ?? null;
		if (projectPath === previousSnippetProjectPath) return;
		previousSnippetProjectPath = projectPath;
		snippetExpansion.cancel();
	});

	$effect(() => focusDelivery.acceptShellRequest(appShell.composerFocusRequest));

	$effect(() => focusDelivery.deliver());

	const imageAttachments = new ImageAttachmentState();

	$effect(() => {
		const images = composerState.images;
		untrack(() => {
			const currentImages = imageAttachments.images;
			const unchanged =
				images.length === currentImages.length &&
				images.every((file, index) => file === currentImages[index]);
			if (unchanged) return;
			imageAttachments.images = images;
			imageAttachments.syncUrls();
		});
	});

	onDestroy(() => {
		nativeInteraction.destroy();
		destroyed = true;
		markdown.destroy();
		loading.destroy();
		projectState.destroy();
		snippetExpansion.cancel();
		promptRefinement.destroy();
		imageAttachments.revokeAll();
	});

	$effect(() => {
		const request = composerState.draftAppendRequest;
		const selectedChatId = sessions.selectedChatId;
		const target = textarea;
		const visible = isVisible;
		if (
			!request ||
			request.requestId === handledDraftAppendRequestId ||
			request.chatId !== selectedChatId ||
			!target ||
			!visible
		) {
			return;
		}
		const frameId = requestAnimationFrame(() => {
			if (
				composerState.draftAppendRequest?.requestId !== request.requestId ||
				sessions.selectedChatId !== request.chatId ||
				!textarea ||
				!isVisible
			) {
				return;
			}
			textarea.scrollTop = textarea.scrollHeight;
			handledDraftAppendRequestId = request.requestId;
		});
		return () => cancelAnimationFrame(frameId);
	});

	function updateDraft(text: string): void {
		composerState.inputText = text;
		const chatId = sessions.selectedChatId;
		if (chatId) composerState.queueDraftSave(chatId, text);
	}

	async function insertSlashCommand(name: string) {
		if (promptTransformPending) return;
		const trigger =
			ui.slashCommandTrigger ??
			findSlashCommandTrigger(
				composerState.inputText,
				textarea?.selectionStart ?? composerState.inputText.length,
			);
		if (!trigger) {
			ui.closeSlashMenu();
			return;
		}
		const replacement = applySlashCommand(composerState.inputText, trigger, name);
		updateDraft(replacement.text);
		ui.closeSlashMenu();
		await tick();
		focusTextareaAt(replacement.caret);
	}

	async function insertFileMention(path: string) {
		if (promptTransformPending) return;
		if (formattedDraft) return markdown.insertFileMention(path);
		const trigger =
			ui.fileMentionTrigger ??
			findFileMentionTrigger(
				composerState.inputText,
				textarea?.selectionStart ?? composerState.inputText.length,
			);
		if (!trigger) {
			ui.closeFileMenu();
			return;
		}
		const replacement = applyFileMention(composerState.inputText, trigger, path);
		updateDraft(replacement.text);
		ui.closeFileMenu();
		await tick();
		focusTextareaAt(replacement.caret);
	}

	function focusTextareaAt(caret: number): void {
		textarea?.focus({ preventScroll: true });
		textarea?.setSelectionRange(caret, caret);
		if (textarea && caret === textarea.value.length) {
			textarea.scrollTop = textarea.scrollHeight;
		}
	}

	function returnComposerFocus(): void {
		if (destroyed || !isVisible) return;
		if (formattedDraft) void markdown.edit();
		else {
			markdown.reset();
			textarea?.focus({ preventScroll: true });
		}
	}

	async function settleComposerAfterSnippet(caret?: number): Promise<void> {
		await tick();
		if (destroyed || !isVisible) return;
		if (caret !== undefined) textarea?.setSelectionRange(caret, caret);
	}

	function editSnippets(): void {
		appShell.openSnippets(() => appShell.requestComposerFocus());
	}

	function handleCompletionKeyDown(event: KeyboardEvent): boolean {
		if (!fileMenuVisible && !slashMenuVisible) return false;
		const menu = fileMenuVisible ? fileMentionMenu : slashCommandMenu;
		if (menu?.handleKeyDown(event)) return true;
		if (menu && !fileMenuVisible && event.key === 'Enter') return false;
		if (!['ArrowDown', 'ArrowUp', 'Enter', 'Tab'].includes(event.key)) return false;
		event.preventDefault();
		return true;
	}

	function resolveKeydownAction(event: KeyboardEvent): ComposerEnterAction {
		return resolveComposerKeydownAction(event, {
			sendByShiftEnter: localSettings.sendByShiftEnter,
			mobileSendKey: localSettings.mobileSendKey,
			steerWithCtrlEnter: localSettings.steerWithCtrlEnter,
			isMobile: appShell.isMobile,
			softKeyboardVisible: appShell.keyboardHeight > 0,
		});
	}

	function handleKeyDown(event: KeyboardEvent) {
		if (event.isComposing || event.keyCode === 229) return;
		if (ui.formattedSwitchPending || promptTransformPending) {
			if (event.key === 'Enter' && resolveKeydownAction(event) !== 'newline') {
				event.preventDefault();
			}
			return;
		}
		if (handleCompletionKeyDown(event)) return;
		if (promptRecall.handleKeyDown(event)) {
			void markdown.edit();
			return;
		}
		if (event.key !== 'Enter') return;
		const action = resolveKeydownAction(event);
		if (action === 'newline') return;

		event.preventDefault();
		const ctrlEnter = event.ctrlKey && !event.metaKey && !event.altKey && !event.shiftKey;
		handleFormSubmit(action, ctrlEnter ? 'dom' : undefined);
	}

	function applySetting(change: () => void): void {
		if (currentSelectionMissing) return;
		change();
	}

	function handleFormSubmit(
		action: Exclude<ComposerEnterAction, 'newline'> = 'submit',
		source?: 'native' | 'dom',
	) {
		if (!canSubmit || (source && nativeInteraction.consumePair(source))) return;
		const command = conversationInput ? parseSnippetCommand(composerState.inputText) : { kind: 'none' as const };
		if (command.kind === 'invalid') {
			notifications.error(m.snippets_command_name_required());
			return;
		}
		if (command.kind === 'valid') {
			returnComposerFocus();
			void snippetExpansion.expandInvocation(command, chips.scriptTarget);
			return;
		}
		if (formattedDraft) void markdown.edit();
		if (action === 'steer-preferred') onSteerPreferredSubmit();
		else onsubmit();
	}

	const nativeInteraction = new NativeComposerInteraction({
		input: () => (formattedDraft ? ui.formattedTarget : textarea),
		document: () => formattedDraft?.document,
		chatId: () => sessions.selectedChatId,
		presented: () => isVisible && isPresented && !ui.composerEditorOpen,
		readOnly: () =>
			isDisabled || promptTransformPending || (!formattedDraft && (textarea?.readOnly ?? true)),
		completionMenuOpen: () => fileMenuVisible || slashMenuVisible || ui.snippetPalette.isOpen,
		steerWithCtrlEnter: () => localSettings.steerWithCtrlEnter,
		onSteerOrSubmit: () => handleFormSubmit('steer-preferred', 'native'),
	});
	$effect(() => nativeInteraction.sync());
	$effect(() => nativeInteraction.syncShortcut());
	function updateTriggers(value: string, caret: number, composing = false): void {
		const mode = conversationInput ? 'conversation' : 'literal';
		ui.updateTriggers(value, caret, localSettings.snippetTrigger, composing, mode);
	}

	function handleInput(event: Event) {
		promptRecall.reset();
		const target = event.currentTarget as HTMLTextAreaElement;
		if (isDisabled || promptRefinement.pending) {
			markdown.reset();
			target.value = composerState.inputText;
			return;
		}
		if (snippetExpansion.pending) snippetExpansion.cancel();
		const value = target.value;
		updateDraft(value);
		updateTriggers(value, target.selectionStart, (event as InputEvent).isComposing);
		markdown.input(event as InputEvent);
	}
	const selectedIsProcessing = $derived(isChatProcessing(sessions.selectedChat));
	const thinkingReducedMotion = $derived(selectedIsProcessing && localSettings.reduceMotion);
	const capabilityAgentId = $derived(sessions.selectedChat?.agentId ?? agentState.agentId);
	const chatAgent = $derived(chatCatalog.getAgent(capabilityAgentId));
	const isDisabled = $derived(directAdmissionPending && sessions.selectedChat?.status === 'draft');
	const currentSelectionMissing = $derived(sessions.selectedChat === null);
	const chips = new ComposerPreambles({
		get transcriptViewId() { return transcriptViewId; },
		get scriptPermission() { return scriptPermission; },
		get conversationInput() { return conversationInput; },
		palette: ui.snippetPalette, snippetExpansion,
	});
	const canFormat = $derived(
		isVisible && isPresented && !isDisabled && !promptTransformPending && !ui.composerEditorOpen,
	);
	$effect.pre(() => {
		const chatId = sessions.selectedChatId;
		composerState.inputText;
		canFormat;
		markdownInput;
		localSettings.composerInputMode;
		untrack(() => {
			if (!markdown.handleChatSwitch(chatId)) return;
			snippetExpansion.cancel();
			promptRefinement.abort();
			attachmentController.resetDrag();
		});
	});
	const commandTarget = $derived.by(() => {
		if (sessions.selectedChat?.status !== 'running') return null;
		return chatCommandTarget(
			composerState.inputText,
			chatAgent?.executionPolicy,
			chatCatalog.supportsFork(capabilityAgentId),
		);
	});
	const submissionCatalogGate = $derived({
		chat: sessions.selectedChat,
		selection: submissionSelection,
		commandTarget,
		inheritsQueuedOwner,
		hasPendingHandoff,
		agentAvailable: Boolean(submissionAgent),
		executionPolicy: submissionAgent?.executionPolicy ?? null,
		executorHasSnapshot: executors.hasSnapshot,
		catalogValidated: submissionCatalog.isValidated,
	});
	const submissionReadiness = $derived(resolveSubmissionReadiness({
		...submissionCatalogGate,
		caller: 'composer',
		text: composerState.inputText,
		attachmentCount: composerState.images.length,
		transformPending: promptTransformPending,
		unsupportedAttachments: attachmentError !== null,
		directAdmissionPending,
		restoringQueuedSettings,
		executorReady: executors.isReady(submissionExecutorId),
		providerAvailable,
	}));
	const catalogBlocksSubmission = $derived(doesCatalogBlockSubmission(submissionCatalogGate));
	const noticePresentation = $derived.by<ComposerAvailabilityNoticePresentation | null>(() => {
		const chatId = sessions.selectedChatId;
		if (!isVisible || !chatId) return null;
		const catalog = submissionCatalog;
		const project = submissionProject;
		const notice = resolveComposerAvailabilityNotice({
			executorId: submissionExecutorId, executors, catalog, providerAvailable, catalogBlocksSubmission,
			projectTarget: project, projectResolution: noticeSnapshot,
		});
		if (!notice) return null;
		const current = () => sessions.selectedChatId === chatId && submissionCatalog === catalog && submissionProject === project;
		return {
			chatId,
			notice,
			retrying: notice.kind === 'project-unavailable'
				? selectedProjectResolution.kind === 'resolving'
				: notice.kind === 'catalog-failed' && catalog.isRefreshing,
			onChooseProjectFolder: canChooseProjectFolder ? () => onChooseProjectFolder?.(chatId) : undefined,
			onRetry: () => {
				if (!current()) return;
				if (notice.kind !== 'project-unavailable' || (!catalog.isValidated && catalog.error)) void catalog.forceRefresh();
				if (project && projectBlocked) projectState.retry();
			},
		};
	});
	$effect(() => {
		const presentation = noticePresentation;
		untrack(() => onAvailabilityNoticeChange?.(presentation));
	});
	onDestroy(() => onAvailabilityNoticeChange?.(null));
	const canSubmit = $derived(
		!ui.formattedSwitchPending && submissionReadiness.kind === 'ready' &&
		chips.canSubmit,
	);
	const modelsLoading = $derived(submissionReadiness.kind === 'blocked' &&
		submissionReadiness.reason === 'catalog-loading' && !submissionCatalog.error);
	const loading = new ComposerLoadingIndicator(() => modelsLoading ? submissionCatalog : null);
	const sendTitle = $derived.by(() => {
		if (modelsLoading) return m.chat_composer_loading_models();
		if (!commandTarget && requiresQueuedSubmission) return m.chat_composer_queue_message();
		return m.chat_composer_send_message();
	});
	const promptTransformStatus = $derived(
		ui.formattedPastePending ? m.chat_composer_pasting() : promptRefinement.pending ? m.chat_composer_refining_prompt() : m.snippets_expanding(),
	);
	const permissionOptions = $derived(
		buildPermissionOptions(modelCatalog.getPermissionModes(agentState.agentId)),
	);
	const thinkingOptions = $derived(
		buildThinkingOptions(modelCatalog.getThinkingModes(agentState.agentId, agentState.model), agentState.model),
	);
	const canAttachImages = $derived(
		modelCatalog.supportsImages(agentState.agentId, agentState.model),
	);
	const fileAttachmentMimeTypes = $derived(
		modelCatalog.fileAttachmentMimeTypes?.(agentState.agentId) ?? ANY_FILE_ATTACHMENT_MIME_TYPE,
	);
	const attachmentSupport = $derived({
		allowImages: canAttachImages,
		fileMimeTypes: fileAttachmentMimeTypes,
	});
	const canAttachAttachments = $derived(hasChatAttachmentSupport(attachmentSupport));
	const attachmentAccept = $derived(chatAttachmentAccept(attachmentSupport));
	const composerShellClass = $derived(
		cn(
			CHAT_DOCK_SHELL_BASE_CLASS,
			CHAT_MAX_WIDTH_DOCK_SHELL_CLASS[localSettings.chatMaxWidth],
			CHAT_MAX_WIDTH_COMPOSER_SPACING_CLASS[localSettings.chatMaxWidth],
		),
	);
	const composerFrameWrapperClass = $derived(chatDockFrameClass(localSettings.chatMaxWidth));
	const composerSurfaceClass = cn('relative z-20', CHAT_DOCK_SURFACE_CLASS, 'shadow-none');
</script>

{#snippet composerSurface()}
	<div
		data-composer
		class={composerSurfaceClass}
		aria-busy={promptTransformPending}
		role="region"
		aria-label={m.chat_composer_message_input_area()}
		ondragenter={(event) => attachmentController.handleDragEnter(event)}
		ondragover={(event) => attachmentController.handleDragOver(event)}
		ondragleave={(event) => attachmentController.handleDragLeave(event)}
		ondrop={(event) => attachmentController.handleDrop(event)}
		onfocusin={nativeInteraction.focus}
		onfocusout={nativeInteraction.focus}
		oncompositionstart={nativeInteraction.compose}
		oncompositionend={nativeInteraction.compose}
		onpaste={(event) => {
			attachmentController.handlePaste(event);
		}}
		{@attach attachProcessingPulse}
		{@attach snippetExpansion.pending && snippetExpansionLayer}
		{@attach promptRefinement.pending &&
			!ui.composerEditorOpen &&
			isPresented &&
			promptRefinement.layerAttachment}
	>
		{#if filesAvailable}
			<FileMentionMenu
				executorContextKey={executors.pathContextKey(agentState.executorId)}
				executorId={agentState.executorId}
				bind:this={fileMentionMenu}
				projectPath={completionProjectPath}
				isVisible={fileMenuVisible}
				{projectPending}
				projectUnavailable={projectBlocked}
				query={ui.fileQuery}
				onSelect={insertFileMention}
				onClose={() => ui.closeFileMenu()}
			/>
		{/if}
		<ComposerSnippetPalette
			open={ui.snippetPalette.isOpen}
			triggerPrefix={conversationInput ? localSettings.snippetTrigger : ''}
			onOpenChange={(nextOpen) => {
				if (!nextOpen) ui.snippetPalette.hide();
			}}
			initialQuery={ui.snippetPalette.initialQuery}
			interactionKey={snippetInteractionKey}
			contextHint={snippetContextHint}
			onInsert={(snippet, argumentsText) =>
				snippetExpansion.insertFromPalette(ui.snippetPalette, snippet, argumentsText)}
			onCancelled={() => {
				const caret = ui.snippetPalette.trigger?.end;
				ui.snippetPalette.dismiss();
				void settleComposerAfterSnippet(caret);
			}}
			onReturnFocus={returnComposerFocus}
			onEditSnippets={() => {
				ui.snippetPalette.dismiss();
				editSnippets();
			}}
			scripts={chips.paletteScripts}
		/>

		<form
			onsubmit={(e) => {
				e.preventDefault();
				handleFormSubmit();
			}}
			class="relative"
		>
			{#if pendingAgentSwitchLabel}
				<PendingAgentSwitchNotice
					agentLabel={pendingAgentSwitchLabel}
					disabled={directAdmissionPending || executionSettingsLocked}
					onCancel={() => onCancelPendingAgentSwitch?.()}
				/>
			{/if}
			{#if !selectedIsProcessing}
				<ResendCandidateChips
					candidates={resendCandidates}
					onExclude={(ordinal) => onExcludeResendCandidate?.(ordinal)}
				/>
			{/if}
			<AttachedPreambleChips
				preambles={chips.attached}
				problem={chips.problem}
				disabled={directAdmissionPending || chips.removing}
				onRemove={(id) => {
					void chips.detach(id);
					returnComposerFocus();
				}}
			/>
			<ComposerAttachmentList
				files={composerState.images}
				previewUrls={imageAttachments.urls}
				disabled={isDisabled || promptTransformPending}
				isDragActive={composerState.isDragActive}
				error={attachmentError}
				class="p-2 bg-muted/40 rounded-lg mx-2 mt-2"
				onRemove={(index) => composerState.removeImage(index)}
			/>

			<input
				bind:this={attachmentController.fileInput}
				type="file"
				accept={attachmentAccept}
				multiple
				disabled={isDisabled || promptTransformPending}
				class="hidden"
				onchange={(event) => attachmentController.handleFileChange(event)}
			/>

			<ComposerInputSurface
				bind:textarea
				text={composerState.inputText}
				draft={formattedDraft}
				disabled={isDisabled}
				busy={promptTransformPending}
				sourceReadOnly={promptRefinement.pending}
				visible={isVisible}
				pendingSwitch={ui.formattedSwitchPending}
				controller={markdown}
				onComposerKeydown={handleKeyDown}
				onCompletionKeydown={handleCompletionKeyDown}
				onInput={handleInput}
				onRecallReset={() => promptRecall.reset()}
			/>

			<ComposerBottomBar
				modelControlsLeft={localSettings.modelControlsLeft}
				image={{
					supported: canAttachAttachments,
					unavailableReason: m.chat_composer_image_attachments_unavailable(),
					onSelect: () => attachmentController.pick(),
				}}
				onOpenSnippetPalette={() => void markdown.openSnippets()}
				onOpenExpandedEditor={() => expandedEditor?.open()}
				onRefinePrompt={() => {
					returnComposerFocus();
					promptRefinement.handleAction();
				}}
				canRefinePrompt={promptRefinement.canStart}
				isPromptRefinementPending={promptRefinement.pending}
				editingDisabled={isDisabled}
				settingsDisabled={directAdmissionPending || currentSelectionMissing}
				{executionSettingsLocked}
				isPromptTransformPending={promptTransformPending}
				{promptTransformStatus}
				{scriptPermission}
				permission={{
					options: permissionOptions,
					selected: agentState.permissionMode,
					onSelect: (mode) =>
						applySetting(() => {
							agentState.permissionMode = mode;
							onPermissionModeChange?.(mode);
						}),
				}}
				effort={{
					options: thinkingOptions,
					selected: agentState.thinkingMode,
					onSelect: (mode) =>
						applySetting(() => {
							agentState.thinkingMode = mode;
							onThinkingModeChange?.(mode);
						}),
				}}
				send={{ enabled: canSubmit, loading: loading.showSpinner, title: sendTitle, onSend: () => handleFormSubmit() }}
				executor={{
					executors,
					executorId: agentState.executorId,
					onSelect: (id) => {
						if (id !== agentState.executorId) applySetting(() => onExecutorChange?.(id));
					},
				}}
				agentSettings={{
					descriptors: modelCatalog.getAgentSettingsDescriptors(agentState.agentId),
					envelope: agentState.agentSettings,
					defaults: modelCatalog.getDefaultAgentSettings(agentState.agentId),
					onChange: (descriptor, value) =>
						applySetting(() => onAgentSettingChange?.(descriptor, value)),
				}}
				model={{ ...activeModel, onChange: (next) => applySetting(() => onModelChange?.(next)) }}
			/>
		</form>
	</div>
{/snippet}

{#snippet composerFrame()}
	<div
		class="relative"
		class:composer-thinking-active={selectedIsProcessing}
		class:composer-reduce-motion={thinkingReducedMotion}
	>
		<SlashCommandMenu
			executorContextKey={executors.pathContextKey(agentState.executorId)}
			bind:this={slashCommandMenu}
			agent={agentState.agentId}
			executorId={agentState.executorId}
			projectPath={completionProjectPath}
			chatId={selectedProjectTarget?.kind === 'chat' ? sessions.selectedChatId : null}
			isVisible={slashMenuVisible}
			{conversationInput}
			literalChat={chatAgent?.executionPolicy === 'literal' && Boolean(sessions.selectedChat && sessions.selectedChat.status !== 'draft')}
			{projectPending}
			projectUnavailable={projectBlocked}
			query={ui.slashQuery}
			supportsFork={chatCatalog.supportsFork(capabilityAgentId)}
			supportsSteering={chatCatalog.supportsSteering(capabilityAgentId)}
			canScheduleIn={Boolean(sessions.selectedChat && sessions.selectedChat.status !== 'draft')}
			onSelect={insertSlashCommand}
			onClose={() => ui.closeSlashMenu()}
		/>

		{@render composerSurface()}
	</div>
{/snippet}

<div class={composerShellClass} data-composer-shell data-chat-max-width={localSettings.chatMaxWidth}>
	<div class={composerFrameWrapperClass}>
		{@render composerFrame()}
	</div>
</div>

<PromptComposerEditor
	{conversationInput}
	bind:this={expandedEditor}
	{ui}
	{textarea}
	{isVisible}
	{isPresented}
	{isDisabled}
	{promptTransformPending}
	isPromptRefinementPending={promptRefinement.pending}
	canRefinePrompt={promptRefinement.canStart}
	onRefinePrompt={() => promptRefinement.handleAction()}
	onSourceEditing={() => markdown.reset()}
	openRequestId={composerEditorOpenRequestId}
/>
