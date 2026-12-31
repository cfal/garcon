import type { ScheduledPromptEditorRequest } from '$lib/scheduling/scheduled-prompt-editor';
import { untrack } from 'svelte';
import { createActionSignal } from '$lib/utils/action-signal';
import type { NewChatDialogSeed } from '$lib/chat/new-chat/new-chat-seed';
import type { ScriptPermissionKey } from '$shared/script-permissions';

const APP_SETTINGS_TABS = ['appearance', 'behavior', 'shortcuts'] as const;

export const SETTINGS_TABS = [
	...APP_SETTINGS_TABS,
	'providers',
	'other-agents',
	'authentication',
	'general',
	'automation',
	'notifications',
	'github',
	'executors',
	'browser',
] as const;
export type SettingsTab = (typeof SETTINGS_TABS)[number];

export function isServerSettingsTab(tab: SettingsTab): boolean {
	return !(APP_SETTINGS_TABS as readonly string[]).includes(tab);
}

function normalizeSettingsTab(value: string): SettingsTab {
	return (SETTINGS_TABS as readonly string[]).includes(value)
		? (value as SettingsTab)
		: 'appearance';
}

export interface ChatPreambleSelectionTarget {
	readonly chatId: string;
	readonly transcriptViewId: string;
}

export interface DrawerComposerSelection {
	readonly chatId: string;
	readonly userInteractionGeneration: number;
}

export interface PermissionSettingsTarget {
	readonly section: 'scripts' | 'executors' | 'defaults';
	readonly executorId?: string;
	readonly ruleKey?: ScriptPermissionKey;
}

export interface PendingSettingsDiscard {
	readonly cancel?: () => void;
	readonly id: number;
	readonly returnFocus: HTMLElement | null;
}

function activeFocusTarget(): HTMLElement | null {
	return typeof document !== 'undefined' &&
		document.activeElement instanceof HTMLElement &&
		document.activeElement !== document.body
		? document.activeElement
		: null;
}

export class AppShellStore {
	showSettings = $state(false);
	scheduledPromptEditor = $state.raw<ScheduledPromptEditorRequest | null>(null);
	showScheduledPrompts = $state(false);
	scheduledPromptFocusId = $state<string | null>(null);
	showPreambles = $state(false);
	showSnippets = $state(false);
	showOnboardingWizard = $state(false);
	chatPreambleSelectionTarget = $state<ChatPreambleSelectionTarget | null>(null);
	settingsTab = $state<SettingsTab>('appearance');
	permissionTarget = $state.raw<(PermissionSettingsTarget & { token: number }) | null>(null);
	permissionsDraftDirty = $state(false);
	pendingSettingsDiscard = $state.raw<PendingSettingsDiscard | null>(null);
	sidebarOpen = $state(false);
	isMobile = $state(false);
	composerFocusRequest = $state.raw<{ id: number; drawerSelection?: DrawerComposerSelection }>({
		id: 0,
	});
	keyboardHeight = $state(0);
	projectBasePath = $state('/');

	newChatDialogOpen = $state(false);
	newChatDialogRequestId = $state(0);
	newChatDialogSeed = $state<NewChatDialogSeed | null>(null);

	#newChat = createActionSignal();
	#recenter = createActionSignal();
	#renameSelected = createActionSignal();
	#renameRun = createActionSignal<[runId: string]>();
	#deleteSelected = createActionSignal();
	#newChatDialogSeed = createActionSignal();
	#sidebarSearch = createActionSignal();
	#scheduledPromptReturnFocus: (() => void) | null = null;
	#snippetsReturnFocus: (() => void) | null = null;
	#preamblesReturnFocus: (() => void) | null = null;
	#permissionTargetToken = 0;
	#settingsDiscardToken = 0;
	#pendingSettingsDiscardAction: (() => void) | null = null;
	#executingSettingsExit = false;

	setPermissionsDraftDirty(dirty: boolean): void {
		this.permissionsDraftDirty = dirty;
		if (!dirty) this.dismissPendingSettingsDiscard();
	}

	dismissPendingSettingsDiscard(): void {
		this.pendingSettingsDiscard = null;
		this.#pendingSettingsDiscardAction = null;
	}

	requestSettingsExit(action: () => void): void {
		this.#guardSettingsExit(action);
	}

	confirmSettingsDiscard(id: number): void {
		const pending = this.pendingSettingsDiscard;
		if (!pending || pending.id !== id) return;
		const action = this.#pendingSettingsDiscardAction;
		this.pendingSettingsDiscard = null;
		this.#pendingSettingsDiscardAction = null;
		if (!action) return;
		this.#executingSettingsExit = true;
		try {
			action();
		} finally {
			this.#executingSettingsExit = false;
		}
	}

	cancelSettingsDiscard(id: number): void {
		const pending = this.pendingSettingsDiscard;
		if (!pending || pending.id !== id) return;
		this.pendingSettingsDiscard = null;
		this.#pendingSettingsDiscardAction = null;
		pending.cancel?.();
		const target = pending.returnFocus;
		if (!target?.isConnected) return;
		queueMicrotask(() => {
			if (target.isConnected) target.focus({ preventScroll: true });
		});
	}

	#settingsExitNeedsConfirmation(): boolean {
		return this.showSettings && this.settingsTab === 'executors' && this.permissionsDraftDirty;
	}

	#guardSettingsExit(action: () => void, cancel?: () => void): void {
		if (this.#executingSettingsExit || !this.#settingsExitNeedsConfirmation()) {
			action();
			return;
		}
		if (this.pendingSettingsDiscard) return cancel?.();
		this.#pendingSettingsDiscardAction = action;
		this.pendingSettingsDiscard = {
			id: ++this.#settingsDiscardToken,
			cancel,
			returnFocus: activeFocusTarget(),
		};
	}

	openSettings(section: string = 'appearance', target?: PermissionSettingsTarget): void {
		const nextTab = normalizeSettingsTab(section);
		this.#leaveScheduledPrompts(() => this.#openSettings(nextTab, target));
	}

	#openSettings(nextTab: SettingsTab, target?: PermissionSettingsTarget): void {
		this.dismissSnippets();
		this.closeScheduledPrompts();
		this.showOnboardingWizard = false;
		this.dismissPreambles();
		this.showSettings = true;
		this.permissionTarget =
			nextTab === 'executors' && target
				? { ...target, token: ++this.#permissionTargetToken }
				: null;
		this.settingsTab = nextTab;
	}

	consumePermissionTarget(token: number): void {
		if (this.permissionTarget?.token === token) this.permissionTarget = null;
	}

	closeSettings(): void {
		this.#guardSettingsExit(() => {
			this.showSettings = false;
			this.permissionTarget = null;
		});
	}

	openOnboardingWizard(): void {
		this.#leaveScheduledPrompts(() => {
			this.dismissSnippets();
			this.showSettings = false;
			this.permissionTarget = null;
			this.closeScheduledPrompts();
			this.dismissPreambles();
			this.showOnboardingWizard = true;
		});
	}

	closeOnboardingWizard(): void {
		this.showOnboardingWizard = false;
	}

	scheduledPromptExit: ((action: () => void, cancel?: () => void) => void) | null = null;

	#leaveScheduledPrompts(action: () => void, cancel?: () => void) {
		if (this.scheduledPromptExit) this.scheduledPromptExit(action, cancel);
		else this.#guardSettingsExit(action, cancel);
	}

	#prepareScheduledPrompts(): void {
		this.dismissSnippets();
		this.dismissPreambles();
		this.showSettings = false;
		this.permissionTarget = null;
		this.showOnboardingWizard = false;
		this.closeScheduledPrompts();
	}

	openScheduledPrompts(focusId: string | null = null, cancel?: () => void): void {
		this.#leaveScheduledPrompts(() => {
			this.#prepareScheduledPrompts();
			this.showScheduledPrompts = true;
			this.scheduledPromptFocusId = focusId;
		}, cancel);
	}

	openScheduledPromptEditor(request: ScheduledPromptEditorRequest, returnFocus: () => void): void {
		this.#leaveScheduledPrompts(() => {
			this.#prepareScheduledPrompts();
			this.scheduledPromptEditor = request;
			this.#scheduledPromptReturnFocus = returnFocus;
		});
	}

	closeScheduledPromptEditor(request: ScheduledPromptEditorRequest): void {
		if (request !== this.scheduledPromptEditor) return;
		const returnFocus = this.#scheduledPromptReturnFocus;
		this.closeScheduledPrompts();
		if (returnFocus) queueMicrotask(returnFocus);
	}

	closeScheduledPrompts(): void {
		this.showScheduledPrompts = false;
		this.scheduledPromptFocusId = null;
		this.scheduledPromptEditor = null;
		this.#scheduledPromptReturnFocus = null;
	}

	openPreambles(returnFocus?: () => void): void {
		this.#leaveScheduledPrompts(() => {
			this.dismissSnippets();
			this.showSettings = false;
			this.permissionTarget = null;
			this.closeScheduledPrompts();
			this.showOnboardingWizard = false;
			this.#preamblesReturnFocus = returnFocus ?? null;
			this.showPreambles = true;
		});
	}

	openPreamblesOverScheduledPrompts(returnFocus?: () => void): void {
		this.#guardSettingsExit(() => {
			this.dismissSnippets();
			this.showSettings = false;
			this.permissionTarget = null;
			this.showOnboardingWizard = false;
			this.#preamblesReturnFocus = returnFocus ?? null;
			this.showPreambles = true;
		});
	}

	closePreambles(): void {
		this.showPreambles = false;
		const returnFocus = this.#preamblesReturnFocus;
		this.#preamblesReturnFocus = null;
		if (returnFocus) queueMicrotask(returnFocus);
	}

	dismissPreambles(): void {
		this.showPreambles = false;
		this.#preamblesReturnFocus = null;
	}

	openChatPreambleSelection(chatId: string, transcriptViewId: string): void {
		this.chatPreambleSelectionTarget = { chatId, transcriptViewId };
	}

	closeChatPreambleSelection(): void {
		this.chatPreambleSelectionTarget = null;
	}

	openSnippets(returnFocus?: () => void): void {
		this.#leaveScheduledPrompts(() => {
			this.showSettings = false;
			this.permissionTarget = null;
			this.closeScheduledPrompts();
			this.showOnboardingWizard = false;
			this.dismissPreambles();
			this.#snippetsReturnFocus = returnFocus ?? null;
			this.showSnippets = true;
		});
	}

	closeSnippets(): void {
		this.showSnippets = false;
		const returnFocus = this.#snippetsReturnFocus;
		this.#snippetsReturnFocus = null;
		if (returnFocus) queueMicrotask(returnFocus);
	}

	openSnippetsOverScheduledPrompts(returnFocus?: () => void): void {
		this.#guardSettingsExit(() => {
			this.showSettings = false;
			this.permissionTarget = null;
			this.showOnboardingWizard = false;
			this.dismissPreambles();
			this.#snippetsReturnFocus = returnFocus ?? null;
			this.showSnippets = true;
		});
	}

	dismissSnippets(): void {
		this.showSnippets = false;
		this.#snippetsReturnFocus = null;
	}

	setSettingsTab(tab: string): void {
		const nextTab = normalizeSettingsTab(tab);
		if (nextTab === this.settingsTab) {
			this.#setSettingsTab(nextTab);
			return;
		}
		this.#guardSettingsExit(() => this.#setSettingsTab(nextTab));
	}

	#setSettingsTab(nextTab: SettingsTab): void {
		this.settingsTab = nextTab;
		this.permissionTarget = null;
	}

	setSidebarOpen(open: boolean): void {
		this.sidebarOpen = open;
	}

	onNewChatRequested(cb: () => void): () => void {
		return this.#newChat.subscribe(cb);
	}

	onSidebarRecenterRequested(cb: () => void): () => void {
		return this.#recenter.subscribe(cb);
	}

	onRenameSelectedChatRequested(cb: () => void): () => void {
		return this.#renameSelected.subscribe(cb);
	}

	onRenameRunRequested(cb: (runId: string) => void): () => void {
		return this.#renameRun.subscribe(cb);
	}

	onDeleteSelectedChatRequested(cb: () => void): () => void {
		return this.#deleteSelected.subscribe(cb);
	}

	onNewChatDialogSeed(cb: () => void): () => void {
		return this.#newChatDialogSeed.subscribe(cb);
	}

	requestSidebarRecenterToSelected(): void {
		this.#recenter.emit();
	}

	requestRenameSelectedChat(): void {
		this.#renameSelected.emit();
	}

	requestRenameRun(runId: string): void {
		this.#renameRun.emit(runId);
	}

	requestDeleteSelectedChat(): void {
		this.#deleteSelected.emit();
	}

	requestNewChat(): void {
		this.#newChat.emit();
	}

	requestComposerFocus(drawerSelection?: DrawerComposerSelection): void {
		this.composerFocusRequest = {
			id: untrack(() => this.composerFocusRequest.id) + 1,
			drawerSelection,
		};
	}

	openNewChatDialog(seed?: NewChatDialogSeed): void {
		this.newChatDialogSeed = seed ?? null;
		this.newChatDialogRequestId += 1;
		this.newChatDialogOpen = true;
		this.#newChatDialogSeed.emit();
	}

	closeNewChatDialog(): void {
		this.newChatDialogOpen = false;
	}

	onSidebarSearchRequested(cb: () => void): () => void {
		return this.#sidebarSearch.subscribe(cb);
	}

	openSidebarSearch(): void {
		this.#sidebarSearch.emit();
	}
}

export function createAppShellStore(): AppShellStore {
	return new AppShellStore();
}
