<script lang="ts">
	import X from '@lucide/svelte/icons/x';
	import { Button } from '$lib/components/ui/button';
	import AgentPill from '$lib/components/shared/AgentPill.svelte';
	import { isDirectAgentId } from '$lib/agents/direct-agents.js';
	import { getTagColorClasses } from '$lib/utils/tag-colors';
	import type { AgentId } from '$shared/agents';
	import type { PreambleFormState } from './preamble-form-state.svelte.js';
	import * as m from '$lib/paraglide/messages.js';

	interface AgentOption {
		readonly id: AgentId;
		readonly label: string;
	}

	let {
		form,
		agents,
		knownTags,
		allowDirectChats,
	}: {
		form: PreambleFormState;
		agents: readonly AgentOption[];
		knownTags: readonly string[];
		allowDirectChats: boolean;
	} = $props();

	let agentError = $state<string | null>(null);
	const componentId = $props.id();

	const agentOptions = $derived.by(() => {
		const byId = new Map(agents.map((agent) => [agent.id, agent]));
		for (const agentId of form.agentIds) {
			if (!byId.has(agentId)) byId.set(agentId, { id: agentId, label: agentId });
		}

		const selected = new Set(form.agentIds);
		const standardAgents: AgentOption[] = [];
		const directAgents: AgentOption[] = [];
		for (const agent of byId.values()) {
			if (!isDirectAgentId(agent.id)) {
				standardAgents.push(agent);
				continue;
			}
			if (allowDirectChats || selected.has(agent.id)) directAgents.push(agent);
		}
		return [...standardAgents, ...directAgents];
	});

	function handleAgentToggle(agentId: AgentId): void {
		if (form.toggleAgent(agentId)) {
			agentError = null;
			return;
		}
		agentError = m.preambles_filter_limit_reached();
	}

	function handleTagKeydown(event: KeyboardEvent): void {
		if (event.isComposing || event.keyCode === 229) return;
		if (event.key !== 'Enter' && event.key !== ',') return;
		event.preventDefault();
		form.addTag();
	}
</script>

{#snippet any(label: string, selected: boolean, clear: () => void)}
	<button
		type="button"
		class="rounded-full border px-2 py-1 text-xs font-medium aria-pressed:border-primary aria-pressed:bg-muted"
		aria-label={label}
		aria-pressed={selected}
		onclick={clear}>{m.preambles_any()}</button
	>
{/snippet}

<div class="grid gap-2 sm:grid-cols-[10rem_minmax(0,1fr)]">
	<p class="text-sm font-medium text-foreground">{m.preambles_agent_filter_label()}</p>
	<div class="min-w-0 space-y-2">
		<div class="flex flex-wrap gap-2" data-slot="preamble-agent-filters">
			{@render any(m.preambles_any_agent(), !form.agentIds.length, () => {
				form.agentIds = [];
				agentError = null;
			})}
			{#each agentOptions as agent (agent.id)}
				<svelte:boundary>
					<AgentPill
						agentId={agent.id}
						label={agent.label}
						appearance="neutral"
						selected={form.agentIds.includes(agent.id)}
						ariaLabel={m.preambles_agent_filter_toggle({ agent: agent.label })}
						onclick={() => handleAgentToggle(agent.id)}
						class="px-2 py-1 text-xs transition-opacity hover:opacity-80 disabled:opacity-50"
					/>
					{#snippet failed()}
						<span class="text-xs text-muted-foreground">
							{m.preamble_selection_row_unavailable()}
						</span>
					{/snippet}
				</svelte:boundary>
			{/each}
		</div>
		<p class="text-xs text-destructive empty:hidden" role={agentError ? 'alert' : undefined}>
			{agentError ?? ''}
		</p>
	</div>
</div>

<div class="grid gap-2 sm:grid-cols-[10rem_minmax(0,1fr)]">
	<p class="text-sm font-medium text-foreground">{m.preambles_tag_filter_label()}</p>
	<div class="min-w-0 space-y-2">
		{#if form.tagFilterTags.length >= 2}
			<div class="flex flex-wrap gap-3 text-sm">
				<label class="flex items-center gap-2">
					<input
						type="radio"
						name={`${componentId}-tag-match-mode`}
						value="any"
						bind:group={form.tagFilterMode}
					/>
					{m.preambles_tag_filter_any()}
				</label>
				<label class="flex items-center gap-2">
					<input
						type="radio"
						name={`${componentId}-tag-match-mode`}
						value="all"
						bind:group={form.tagFilterMode}
					/>
					{m.preambles_tag_filter_all()}
				</label>
			</div>
		{/if}
		<div class="flex flex-wrap items-center gap-1.5">
			{@render any(m.preambles_any_tag(), !form.tagFilterTags.length && !form.tagInput.trim(), () => {
				form.tagFilterTags = [];
				form.tagInput = '';
				form.tagError = null;
			})}
			{#each form.tagFilterTags as tag (tag)}
				<svelte:boundary>
					<button
						type="button"
						class="inline-flex min-h-9 items-center gap-1 rounded-full border px-3 text-sm font-medium transition-opacity hover:opacity-80 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-offset-1 {getTagColorClasses(
							tag,
						)}"
						onclick={() => form.removeTag(tag)}
						aria-label={m.preambles_tag_filter_remove({ tag })}
					>
						{tag}
						<X class="h-3 w-3" aria-hidden="true" />
					</button>
					{#snippet failed()}
						<span class="text-xs text-muted-foreground">
							{m.preamble_selection_row_unavailable()}
						</span>
					{/snippet}
				</svelte:boundary>
			{/each}
		</div>
		<div class="flex gap-2">
			<input
				type="text"
				list={`${componentId}-known-tags`}
				bind:value={form.tagInput}
				onkeydown={handleTagKeydown}
				oninput={() => (form.tagError = null)}
				placeholder={m.preambles_tag_filter_placeholder()}
				aria-label={m.preambles_tag_filter_add_label()}
				aria-invalid={Boolean(form.tagError)}
				aria-describedby={`${componentId}-tag-filter-error`}
				class="h-10 min-w-0 flex-1 rounded-md border border-input bg-background px-3 text-base outline-none focus-visible:ring-2 focus-visible:ring-ring sm:pointer-fine:text-sm"
			/>
			<datalist id={`${componentId}-known-tags`}>
				{#each knownTags as tag (tag)}
					<option value={tag}></option>
				{/each}
			</datalist>
			<Button
				type="button"
				variant="secondary"
				onclick={() => form.addTag()}
				disabled={!form.tagInput.trim()}
			>
				{m.preambles_tag_filter_add()}
			</Button>
		</div>
		<p
			id={`${componentId}-tag-filter-error`}
			class="text-xs text-destructive empty:hidden"
			role={form.tagError ? 'alert' : undefined}
		>
			{form.tagError ?? ''}
		</p>
	</div>
</div>
