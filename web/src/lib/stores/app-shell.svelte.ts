import type { ScheduledPromptEditorRequest } from '$lib/scheduling/scheduled-prompt-editor';
import { untrack } from 'svelte';
import { createActionSignal } from '$lib/utils/action-signal';
import type { NewChatDialogSeed } from '$lib/chat/new-chat/new-chat-seed';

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

export class AppShellStore {
	showSettings = $state(false);
	scheduledPromptEditor = $state.raw<ScheduledPromptEditorRequest | null>(null);
	#scheduledPromptReturnFocus: (() => void) | null = null;
	showScheduledPrompts = $state(false);
	scheduledPromptFocusId = $state<string | null>(null);
	showPreambles = $state(false);
	showSnippets = $state(false);
	showOnboardingWizard = $state(false);
	chatPreambleSelectionTarget = $state<ChatPreambleSelectionTarget | null>(null);
	settingsTab = $state<SettingsTab>('appearance');
	sidebarOpen = $state(false);
	isMobile = $state(false);
	composerFocusRequest = $state.raw<{ id: number; drawerSelection?: DrawerComposerSelection }>({ id: 0 });
	keyboardHeight = $state(0);
	projectBasePath = $state('/');

	newChatDialogOpen = $state(false);
	newChatDialogRequestId = $state(0);
	newChatDialogSeed = $state<NewChatDialogSeed | null>(null);

	#newChat = createActionSignal();
	#recenter = createActionSignal();
	#renameSelected = createActionSignal();
	#deleteSelected = createActionSignal();
	#newChatDialogSeed = createActionSignal();
	#sidebarSearch = createActionSignal();
	#snippetsReturnFocus: (() => void) | null = null;
	#preamblesReturnFocus: (() => void) | null = null;

	openSettings(section: string = 'appearance'): void {
		this.dismissSnippets();
		this.closeScheduledPrompts();
		this.showOnboardingWizard = false;
		this.dismissPreambles();
		this.showSettings = true;
		this.settingsTab = normalizeSettingsTab(section);
	}

	closeSettings(): void {
		this.showSettings = false;
	}

	openOnboardingWizard(): void {
		this.dismissSnippets();
		this.showSettings = false;
		this.closeScheduledPrompts();
		this.dismissPreambles();
		this.showOnboardingWizard = true;
	}

	closeOnboardingWizard(): void {
		this.showOnboardingWizard = false;
	}

	openScheduledPrompts(focusId: string | null = null): void {
		this.dismissSnippets();
		this.showSettings = false;
		this.showOnboardingWizard = false;
		this.dismissPreambles();
		this.closeScheduledPrompts();
		this.showScheduledPrompts = true;
		this.scheduledPromptFocusId = focusId;
	}

	openScheduledPromptEditor(request: ScheduledPromptEditorRequest, returnFocus: () => void): void {
		this.dismissSnippets();
		this.dismissPreambles();
		this.showSettings = false;
		this.showOnboardingWizard = false;
		this.closeScheduledPrompts();
		this.scheduledPromptEditor = request;
		this.#scheduledPromptReturnFocus = returnFocus;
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
		this.dismissSnippets();
		this.showSettings = false;
		this.closeScheduledPrompts();
		this.showOnboardingWizard = false;
		this.#preamblesReturnFocus = returnFocus ?? null;
		this.showPreambles = true;
	}

	openPreamblesOverScheduledPrompts(returnFocus?: () => void): void {
		this.dismissSnippets();
		this.showSettings = false;
		this.showOnboardingWizard = false;
		this.#preamblesReturnFocus = returnFocus ?? null;
		this.showPreambles = true;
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
		this.showSettings = false;
		this.closeScheduledPrompts();
		this.showOnboardingWizard = false;
		this.dismissPreambles();
		this.#snippetsReturnFocus = returnFocus ?? null;
		this.showSnippets = true;
	}

	closeSnippets(): void {
		this.showSnippets = false;
		const returnFocus = this.#snippetsReturnFocus;
		this.#snippetsReturnFocus = null;
		if (returnFocus) queueMicrotask(returnFocus);
	}

	openSnippetsOverScheduledPrompts(returnFocus?: () => void): void {
		this.showSettings = false;
		this.showOnboardingWizard = false;
		this.dismissPreambles();
		this.#snippetsReturnFocus = returnFocus ?? null;
		this.showSnippets = true;
	}

	dismissSnippets(): void {
		this.showSnippets = false;
		this.#snippetsReturnFocus = null;
	}

	setSettingsTab(tab: string): void {
		this.settingsTab = normalizeSettingsTab(tab);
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

	requestDeleteSelectedChat(): void {
		this.#deleteSelected.emit();
	}

	requestNewChat(): void {
		this.#newChat.emit();
	}

	requestComposerFocus(drawerSelection?: DrawerComposerSelection): void {
		this.composerFocusRequest = { id: untrack(() => this.composerFocusRequest.id) + 1, drawerSelection };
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
