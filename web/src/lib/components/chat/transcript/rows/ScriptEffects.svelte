<script lang="ts">
	import type { ConversationDisclosureStatePort } from '../conversation-feed-item-state.svelte.js';
	import { untrack } from 'svelte';
	import type { ScriptEffect } from '$shared/chat-types';
	import type { ResolveChatReference } from '$lib/chat/transcript/chat-reference.js';
	import {
		getAppShell, getChatSessions, getPreambles, getScheduledPrompts, getWorkflowWorkspace, getWorkspaceCoordinator,
	} from '$lib/context';
	import { appPath } from '$lib/deployment/paths';
	import * as m from '$lib/paraglide/messages.js';
	import { scheduledPromptName } from '$lib/components/scheduled-prompts/scheduled-prompt-view.js';
	import { workflowRunHref } from '$lib/workflows/runs/workflow-run-link.js';
	import ChatReference from '../../ChatReference.svelte';
	import TicketLink from './TicketLink.svelte';
	import { effectLines, target, type EffectLine } from '../script-effects.js';
	import { readableText } from '../visible-text.js';

	let { effects, unknown, disclosureState, resolveChatReference }: {
		effects: readonly ScriptEffect[];
		unknown: boolean;
		disclosureState?: ConversationDisclosureStatePort;
		resolveChatReference?: ResolveChatReference;
	} = $props();

	const shell = getAppShell();
	const schedules = getScheduledPrompts();
	const snippets = getPreambles();
	const workflows = getWorkflowWorkspace();
	const sessions = getChatSessions();
	const workspace = getWorkspaceCoordinator();
	const link = 'rounded-sm text-start text-interactive-accent hover:underline focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring';
	const limit = 10;
	let expanded = $derived(disclosureState?.open('tool-result', 'effects', false) ?? false);
	const visible = $derived(expanded ? effects : effects.slice(0, limit));
	const lines = $derived(visible.map(effect => ({ key: effect.callIndex, items: effectLines(effect) })));
	const warn = $derived(unknown && !visible.some(effect => effect.status === 'unknown'));

	function displayName(name: string | null | undefined, id: string) {
		return name && /[^\s\p{C}\p{M}\p{Default_Ignorable_Code_Point}\u2800]/u.test(name) ? readableText(name) : readableText(id);
	}

	$effect(() => {
		const items = lines.flatMap(line => line.items);
		const heads = workflows.ownerReady ? workflows.saveHeads : null;
		return untrack(() => {
			const release: (() => void)[] = [];
			if (items.some(item => item.kind === 'schedule' && item.id)) release.push(schedules.watchDetails());
			if (items.some(item => item.kind === 'snippet' && item.id)) void snippets.loadInBackground();
			if (heads) {
				const ids = new Set(items.flatMap(item => item.kind === 'workflow' && item.id ? [item.id] : []));
				for (const id of ids) release.push(heads.observe(id));
			}
			return () => release.forEach(stop => stop());
		});
	});

	function resolveChat(id: string) {
		const chat = resolveChatReference?.(id);
		if (!chat) return null;
		const title = displayName(chat.title, id);
		return { ...chat, title: title === id ? null : title };
	}
</script>

{#snippet destination(kind: EffectLine['kind'], id: string)}
	{#if kind === 'chat'}
		<ChatReference chatId={id} hideId inertTooltipPolicy="always" resolution={resolveChat(id)} linkClass={link} />
	{:else if kind === 'ticket'}
		<TicketLink {id} class={link} onOpen={(ticket) => workspace.openTicket(ticket)} />
	{:else if kind === 'run'}
		{@const run = sessions.workflowRuns.find(r => r.runId === id) ?? workflows.runs[id]?.run}
		<a class={link} title={readableText(id)} href={appPath(workflowRunHref(id))}>{displayName(run?.name, id)}</a>
	{:else if kind === 'schedule'}
		{@const schedule = schedules.prompts.find(item => item.id === id)}
		{#if schedule}
			<button type="button" class={link} title={readableText(id)} onclick={() => shell.openScheduledPrompts(id)}>{displayName(scheduledPromptName(schedule), id)}</button>
		{:else}{readableText(id)}{/if}
	{:else if kind === 'snippet'}
		{@const entry = snippets.snapshot?.preambles.find(item => item.id === id)}
		{#if entry}
			<button type="button" class={link} title={readableText(id)} onclick={() => shell.openPreambles(undefined, id)}>{displayName(entry.title, id)}</button>
		{:else}{readableText(id)}{/if}
	{:else if kind === 'workflow'}
		<button type="button" class={link} title={readableText(id)} onclick={() => workflows.showLibrary()}>{displayName(workflows.saveHeads.get(id)?.name, id)}</button>
	{:else}{readableText(id)}{/if}
{/snippet}

{#if warn}
	<p class="text-xs text-muted-foreground">{m.script_tool_unknown_effects_warning()}</p>
{/if}
<ul class="list-disc space-y-1 ps-4 text-xs wrap-anywhere">
	{#each lines as { key, items } (key)}
		<li>
			{#each items as line, i (i)}
				{@const [before, after] = line.text.split(target)}
				{#if i > 0}<br />{/if}
				{#if line.outcome}{line.outcome + ' · '}{/if}{before}{#if line.id && after !== undefined}{@render destination(line.kind, line.id)}{/if}{after ?? ''}
				{#if line.status} <span class="text-muted-foreground">· {line.status}</span>{/if}
			{/each}
		</li>
	{/each}
</ul>
{#if effects.length > limit}
	<button type="button" class="text-xs {link}" aria-expanded={expanded} onclick={() => {
		expanded = !expanded;
		disclosureState?.setOpen('tool-result', 'effects', expanded, false);
	}}>
		{expanded ? m.chat_message_show_less() : m.script_tool_show_all({ count: effects.length })}
	</button>
{/if}
