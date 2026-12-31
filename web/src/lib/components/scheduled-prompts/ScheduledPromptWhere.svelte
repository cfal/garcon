<script lang="ts">
	import ScheduledNewChatComposer from '../settings/ScheduledNewChatComposer.svelte';
	import type { ChatSessionRecord, SessionAgentId } from '$lib/chat/sessions/chat-session-types';
	import type { ScheduledPromptFormState } from '$lib/components/settings/scheduled-prompt-form-state.svelte';
	import { Button } from '$lib/components/ui/button';
	import CircleAlert from '@lucide/svelte/icons/circle-alert';
	import MessageSquare from '@lucide/svelte/icons/message-square';
	import Search from '@lucide/svelte/icons/search';
	import * as m from '$lib/paraglide/messages.js';
	import Segments from '../shared/Segments.svelte';
	let {
		form,
		getSelectableAgentIds,
		chat,
		onKeydown,
		onSelectChat,
		onOpenChat,
	}: {
		form: ScheduledPromptFormState;
		getSelectableAgentIds: (executorId: string) => readonly SessionAgentId[];
		chat: ChatSessionRecord | undefined;
		onKeydown: (event: KeyboardEvent) => void;
		onSelectChat: () => void;
		onOpenChat: (chatId: string) => void;
	} = $props();
</script>

<fieldset class="space-y-2">
	<Segments
		full
		name="chat-target"
		label={m.scheduled_prompts_chat_target()}
		value={form.targetType}
		options={[
			{ value: 'new-chat', label: m.scheduled_prompts_new_chat() },
			{ value: 'existing-chat', label: m.scheduled_prompts_existing_chat() },
		]}
		onChange={(value) => (form.targetType = value)}
	/>
	{#if form.targetType === 'existing-chat'}
		<div class="flex min-w-0 items-center gap-3 rounded-md border bg-background py-2 ps-3 pe-2">
			{#if chat}<MessageSquare class="size-4 shrink-0 text-muted-foreground" />
			{:else if form.existingChatId}<CircleAlert class="size-4 shrink-0 text-destructive" />
			{:else}<MessageSquare class="size-4 shrink-0 text-muted-foreground" />{/if}
			<div class="min-w-0 flex-1">
				{#if chat}
					<button
						class="block max-w-full truncate text-sm font-medium underline-offset-2 hover:underline"
						title={m.scheduled_prompts_open_chat_named({ title: chat.title })}
						onclick={() => onOpenChat(chat.id)}>{chat.title}</button
					>
					<p class="truncate text-xs text-muted-foreground">{chat.projectPath}</p>
				{:else if form.existingChatId}
					<p class="text-sm text-destructive">{m.scheduled_prompts_chat_gone()}</p>
				{:else}<p class="text-sm text-muted-foreground">
						{m.scheduled_prompts_no_chat_selected()}
					</p>{/if}
			</div>
			<Button
				id="scheduled-prompt-chat"
				variant="secondary"
				size="sm"
				class="shrink-0"
				onclick={onSelectChat}
			>
				<Search class="size-4" />{chat
					? m.scheduled_prompts_change_chat()
					: m.scheduled_prompts_select_chat()}
			</Button>
		</div>
		<div class="property top">
			<span>{m.scheduled_prompts_if_busy()}</span>
			<div>
				<Segments
					full
					name="busy-behavior"
					label={m.scheduled_prompts_when_busy()}
					value={form.busyBehavior}
					options={[
						{ value: 'queue', label: m.scheduled_prompts_wait() },
						{ value: 'skip', label: m.scheduled_prompts_skip() },
					]}
					onChange={(value) => (form.busyBehavior = value)}
				/>
				<p class="mt-1.5 text-xs text-muted-foreground">
					{form.busyBehavior === 'queue'
						? m.scheduled_prompts_wait_help()
						: m.scheduled_prompts_skip_help()}
				</p>
			</div>
		</div>
	{:else}
		<ScheduledNewChatComposer {form} {getSelectableAgentIds} {onKeydown} />
	{/if}
</fieldset>
