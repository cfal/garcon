<script lang="ts">
	import { getChatSessions } from '$lib/context';
	import { appPath } from '$lib/deployment/paths';
	import { workflowRunHref } from '$lib/workflows/runs/workflow-run-link.js';
	import type { ScheduledPromptRunLogEntry } from '$shared/scheduled-prompts';
	import ExternalLink from '@lucide/svelte/icons/external-link';
	import MessageSquare from '@lucide/svelte/icons/message-square';
	import * as m from '$lib/paraglide/messages.js';
	let {
		run,
		compact = false,
		onOpenChat,
	}: {
		run: ScheduledPromptRunLogEntry;
		compact?: boolean;
		onOpenChat: (chatId: string) => void;
	} = $props();
	const sessions = getChatSessions();
	const style = $derived([
		'rounded text-muted-foreground hover:bg-accent hover:text-foreground',
		compact
			? 'grid size-8 shrink-0 place-items-center'
			: 'inline-flex items-center gap-1.5 px-2 py-1.5 text-xs',
	]);
	const title = $derived(
		run.workflowRunId ? m.workflow_open_run() : m.scheduled_prompts_open_chat(),
	);
</script>

{#if run.workflowRunId}
	<a
		class={style}
		href={appPath(workflowRunHref(run.workflowRunId))}
		target="_blank"
		rel="noopener"
		{title}
		aria-label={title}
		><ExternalLink class="size-4" />{#if !compact}<span class="max-sm:hidden">{title}</span>{/if}</a
	>
{:else if run.chatId && sessions.byId[run.chatId]}
	{@const { chatId } = run}
	<button class={style} {title} aria-label={title} onclick={() => onOpenChat(chatId)}
		><MessageSquare class="size-4" />{#if !compact}<span class="max-sm:hidden">{title}</span
			>{/if}</button
	>
{/if}
