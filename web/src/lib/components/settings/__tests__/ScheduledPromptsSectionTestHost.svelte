<script lang="ts">
	import { onDestroy } from 'svelte';
	import { setMinuteClock } from '$lib/context';
	import { MinuteClockStore } from '$lib/stores/minute-clock.svelte';
	import { untrack } from 'svelte';
	import ScheduledPromptsSection from '../ScheduledPromptsSection.svelte';
	import { setChatSessions, setModelCatalog, setScheduledPrompts } from '$lib/context';
	import { createExecutorStartupFixture } from '$lib/chat/new-chat/__tests__/executor-startup-fixture';
	import type { NewChatDialogSeed } from '$lib/chat/new-chat/new-chat-seed';
	import type { ModelCatalogStore } from '$lib/agents/model-catalog-store.svelte';
	import { setExecutorsTestContext } from '$lib/executors/__tests__/executors-test-context';
	import { ChatSessionsStore } from '$lib/chat/sessions/chat-sessions.svelte';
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
		onOpenChat = () => {},
		onOpenInNewChat = () => {},
		modelCatalog,
		active = true,
		newChatRequestId = 0,
	}: {
		executors: readonly ExecutorSnapshot[];
		prompts: ScheduledPrompt[];
		chats: ChatListEntry[];
		runLog?: ScheduledPromptRunLogEntry[];
		workflowPromptIds?: string[];
		onOpenChat?: (chatId: string) => void;
		onOpenInNewChat?: (seed: NewChatDialogSeed) => void;
		modelCatalog?: ModelCatalogStore;
		active?: boolean;
		newChatRequestId?: number;
	} = $props();

	setExecutorsTestContext(untrack(() => executors));
	setModelCatalog(untrack(() => modelCatalog ?? createExecutorStartupFixture().modelCatalog));
	const scheduledPrompts = new ScheduledPromptsStore();
	scheduledPrompts.applySnapshot({
		revision: 1,
		prompts: untrack(() => prompts),
		runLog: untrack(() => runLog),
	}, untrack(() => workflowPromptIds));
	setScheduledPrompts(scheduledPrompts);
	const sessions = new ChatSessionsStore();
	for (const chat of untrack(() => chats)) sessions.upsertServerChat(chat);
	setChatSessions(sessions);
</script>

<ScheduledPromptsSection {active} {onOpenChat} {onOpenInNewChat} {newChatRequestId} />
