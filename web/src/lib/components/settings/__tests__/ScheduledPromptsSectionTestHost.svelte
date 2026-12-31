<script lang="ts">
	import { getThemeProfile } from '$lib/theme/themes.js';
	import { setThemeRuntime } from '$lib/context';
	setThemeRuntime({ profile: getThemeProfile('phosphor-light') });
	import { onDestroy } from 'svelte';
	import { setMinuteClock } from '$lib/context';
	import { MinuteClockStore } from '$lib/stores/minute-clock.svelte';
	import { untrack } from 'svelte';
	import ScheduledPromptsDialog from '../../scheduled-prompts/ScheduledPromptsDialog.svelte';
	import { setAppShell } from '$lib/context';
	import { createAppShellStore } from '$lib/stores/app-shell.svelte';
	import { setChatSessions, setModelCatalog, setScheduledPrompts } from '$lib/context';
	import { createExecutorStartupFixture } from '$lib/chat/new-chat/__tests__/executor-startup-fixture';
	import type { NewChatDialogSeed } from '$lib/chat/new-chat/new-chat-seed';
	import type { ModelCatalogStore } from '$lib/agents/model-catalog-store.svelte';
	import { setExecutorsTestContext } from '$lib/executors/__tests__/executors-test-context';
	import { ChatSessionsStore } from '$lib/chat/sessions/chat-sessions.svelte';
	import type { ScheduledPromptEditorRequest } from '$lib/scheduling/scheduled-prompt-editor';
	import { ScheduledPromptsStore } from '$lib/scheduling/scheduled-prompts-store.svelte';
	import type { ChatListEntry } from '$shared/chat-list';
	import type { ExecutorSnapshot } from '$shared/executors';
	import type { ScheduledPrompt, ScheduledPromptRunLogEntry } from '$shared/scheduled-prompts';

	const minuteClock = new MinuteClockStore();
	setMinuteClock(minuteClock);
	onDestroy(() => minuteClock.destroy());

	let {
		executors,
		prompts,
		chats,
		runLog = [],
		workflowPromptIds = [],
		appShell = createAppShellStore(),
		onOpenInNewChat,
		modelCatalog,
		request = null,
		newChatRequestId = 0,
	}: {
		executors: readonly ExecutorSnapshot[];
		prompts: ScheduledPrompt[];
		chats: ChatListEntry[];
		runLog?: ScheduledPromptRunLogEntry[];
		workflowPromptIds?: string[];
		appShell?: ReturnType<typeof createAppShellStore>;
		onOpenInNewChat?: (seed: NewChatDialogSeed) => void;
		modelCatalog?: ModelCatalogStore;
		request?: ScheduledPromptEditorRequest | null;
		newChatRequestId?: number;
	} = $props();

	setExecutorsTestContext(untrack(() => executors));
	setModelCatalog(untrack(() => modelCatalog ?? createExecutorStartupFixture().modelCatalog));
	export const scheduledPrompts = new ScheduledPromptsStore();
	scheduledPrompts.applySnapshot(
		{
			revision: 1,
			prompts: untrack(() => prompts),
			runLog: untrack(() => runLog),
		},
		untrack(() => workflowPromptIds),
	);
	setScheduledPrompts(scheduledPrompts);
	const sessions = new ChatSessionsStore();
	for (const chat of untrack(() => chats)) sessions.upsertServerChat(chat);
	setChatSessions(sessions);
	untrack(() => {
		setAppShell(appShell);
		if (onOpenInNewChat)
			appShell.openNewChatDialog = (seed) => {
				if (seed) onOpenInNewChat(seed);
			};
	});
	$effect(() => {
		appShell.newChatDialogRequestId = newChatRequestId;
	});
</script>

<ScheduledPromptsDialog {request} onClose={() => appShell.closeScheduledPrompts()} />
