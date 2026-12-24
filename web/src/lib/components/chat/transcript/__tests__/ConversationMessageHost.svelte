<script lang="ts">
	import { setExecutorsTestContext } from '$lib/executors/__tests__/executors-test-context';
	import { localExecutor } from '$lib/executors/__tests__/fixtures';
	import type { ExecutorSnapshot } from '$shared/executors';
	import type { ConversationMessageChatContext } from '$lib/chat/transcript/conversation-message-context';
	import ConversationMessage from '../ConversationMessage.svelte';
	import { setNotifications, setAppShell, setChatSessions, setFileSessions, setLocalSettings } from '$lib/context';
	import { createNotificationsStore } from '$lib/stores/notifications.svelte.js';
	import type { ChatMessage } from '$shared/chat-types';
	import {
		FileSessionRegistry,
		type FileOpenRequest,
	} from '$lib/files/sessions/file-session-registry.svelte.js';
	import { createAppShellStore } from '$lib/stores/app-shell.svelte.js';
	import { createChatSessionsStore } from '$lib/chat/sessions/chat-sessions.svelte.js';
	import { createLocalSettingsStore, type LocalSettingsStore } from '$lib/stores/local-settings.svelte.js';
	import { onDestroy, untrack } from 'svelte';
	import type { ConversationDisclosureStatePort } from '../ConversationFeedItemState.svelte.js';
	import { setCanonicalWorkspaceLayout } from '../../__tests__/workspace-layout-test-context.js';
	import type { ComposerQuestion } from '$lib/chat/composer/composer-question.js';
	import { setComposerQuestionPresentation } from '$lib/chat/composer/composer-question-context.js';

	type OpenAutoInput = FileOpenRequest;

	interface Props {
		isVisible?: boolean;
		localSettings?: LocalSettingsStore;
		executors?: readonly ExecutorSnapshot[];
		executorUpdate?: readonly ExecutorSnapshot[];
		chatContext?: ConversationMessageChatContext;
		message: ChatMessage;
		rowId?: string;
		openAuto?: (input: OpenAutoInput) => void;
		projectBasePath?: string;
		chatProjectPath?: string;
		isMobile?: boolean;
		forkUpToSeq?: number;
		showThinking?: boolean;
		onAppendToDraft?: (block: string) => void;
		openNewChatDialog?: (opts: { prefill: string }) => void;
		onForkChat?: (upToSeq?: number) => void;
		onClearBefore?: (ordinal: number) => void;
		onGenerateTitleFromMessage?: (message: string, messageSeq?: number) => void | Promise<void>;
		canForkAtMessageNow?: boolean;
		alwaysExpandCliMessages?: boolean;
		disclosureState?: ConversationDisclosureStatePort;
		chatTitles?: Record<string, string>;
		chatTitleUpdate?: { chatId: string; title: string };
		selectedChatId?: string;
		removableChatId?: string;
		dockedQuestion?: ComposerQuestion | null;
	}

	let {
		isVisible = true,
		localSettings: suppliedLocalSettings,
		executors,
		executorUpdate,
		chatContext,
		message,
		rowId,
		openAuto = () => {},
		projectBasePath = '/workspace',
		chatProjectPath = '/workspace/project',
		isMobile = false,
		forkUpToSeq,
		showThinking,
		onAppendToDraft,
		openNewChatDialog = () => {},
		onForkChat,
		onClearBefore,
		onGenerateTitleFromMessage,
		canForkAtMessageNow = true,
		alwaysExpandCliMessages = false,
		disclosureState,
		chatTitles = {},
		chatTitleUpdate,
		selectedChatId = 'chat-1',
		removableChatId,
		dockedQuestion = null,
	}: Props = $props();
	setComposerQuestionPresentation({ get question() { return dockedQuestion; } });
	const executorStore = setExecutorsTestContext(
		untrack(() => executors ?? [{ ...localExecutor, projectBasePath }]),
	);
	setCanonicalWorkspaceLayout();
	const notifications = setNotifications(createNotificationsStore());
	const initialHost = untrack(() => ({
		projectBasePath,
		chatProjectPath,
		isMobile,
		alwaysExpandCliMessages,
		chatTitles,
		selectedChatId,
	}));

	const chatSessions = createChatSessionsStore();
	function createDraft(chatId: string, title: string): void {
		chatSessions.createDraft({
			id: chatId,
			projectPath: initialHost.chatProjectPath,
			startup: {
				agentId: 'claude',
				model: 'opus',
				permissionMode: 'default',
				thinkingMode: 'none',
				agentSettings: { ownerId: 'claude', schemaVersion: 1, values: {} },
				firstMessage: title,
			},
		});
	}
	createDraft(initialHost.selectedChatId, '');
	for (const [chatId, title] of Object.entries(initialHost.chatTitles)) {
		if (chatId === initialHost.selectedChatId) chatSessions.patchChat(chatId, { title });
		else createDraft(chatId, title);
	}
	chatSessions.setSelectedChatId(initialHost.selectedChatId);
	setChatSessions(chatSessions);

	const fileSessions = new FileSessionRegistry({
		getIsMobile: () => isMobile,
		getDefaultPlacement: () => ({ type: 'window', windowId: 'window-main' }),
		getEditorSettings: () => ({ wordWrap: false, showLineNumbers: true, fontSize: 12 }),
		getPlacement: () => ({
			async placeFileSession() {
				return 'cancelled';
			},
			async focusFileSession() {},
		}),
	});
	fileSessions.open = async (input: OpenAutoInput) => {
		openAuto(input);
		return null;
	};
	setFileSessions(fileSessions);

	const appShell = createAppShellStore();
	appShell.projectBasePath = initialHost.projectBasePath;
	appShell.isMobile = initialHost.isMobile;
	appShell.openNewChatDialog = (seed) => openNewChatDialog({ prefill: seed?.prefill ?? '' });
	setAppShell(appShell);

	const localSettings = untrack(() => suppliedLocalSettings ?? createLocalSettingsStore());
	localSettings.autoExpandTools = false;
	localSettings.alwaysExpandCliMessages = initialHost.alwaysExpandCliMessages;
	setLocalSettings(localSettings);
	onDestroy(() => localSettings.destroy());

	let draftPreview = $state('');
</script>

<ConversationMessage
	{isVisible}
	{chatContext}
	{message}
	{rowId}
	{forkUpToSeq}
	{showThinking}
	{onForkChat}
	{onClearBefore}
	onAppendToDraft={(block) => {
		draftPreview += block;
		onAppendToDraft?.(block);
	}}
	{onGenerateTitleFromMessage}
	{canForkAtMessageNow}
	{disclosureState}
/>

<output data-testid="draft-preview">{draftPreview}</output>
{#if executorUpdate}
	<button type="button" onclick={() => executorStore.applySnapshot(executorUpdate!)}>
		Update executors
	</button>
{/if}
{#each notifications.items as notification (notification.id)}
	<output>{notification.message}</output>
{/each}

{#if chatTitleUpdate}
	<button
		type="button"
		aria-label="Update chat title"
		onclick={() => chatSessions.patchChat(chatTitleUpdate.chatId, { title: chatTitleUpdate.title })}
	>
		Update chat title
	</button>
{/if}

{#if removableChatId}
	<button
		type="button"
		aria-label="Remove chat"
		onclick={() => chatSessions.removeChat(removableChatId)}
	>
		Remove chat
	</button>
{/if}
