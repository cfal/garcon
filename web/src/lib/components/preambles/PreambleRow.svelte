<script lang="ts">
	import { Button } from '$lib/components/ui/button';
	import { Switch } from '$lib/components/ui/switch';
	import AgentPill from '$lib/components/shared/AgentPill.svelte';
	import ColoredTag from '$lib/components/shared/ColoredTag.svelte';
	import type { Preamble } from '$shared/preambles';
	import ArrowDown from '@lucide/svelte/icons/arrow-down';
	import ArrowUp from '@lucide/svelte/icons/arrow-up';
	import Database from '@lucide/svelte/icons/database';
	import Pencil from '@lucide/svelte/icons/pencil';
	import Trash2 from '@lucide/svelte/icons/trash-2';
	import * as m from '$lib/paraglide/messages.js';

	interface Props {
		preamble: Preamble;
		index: number;
		total: number;
		textError?: string;
		scriptError?: string;
		disabled?: boolean;
		reorderDisabled?: boolean;
		onEdit: () => void;
		onOpenStorage: () => void;
		onRemove: () => void;
		onMoveUp: () => void;
		onMoveDown: () => void;
		onEnabledChange: (enabled: boolean) => void;
	}

	let {
		preamble,
		index,
		total,
		textError,
		scriptError,
		disabled = false,
		reorderDisabled = false,
		onEdit,
		onOpenStorage,
		onRemove,
		onMoveUp,
		onMoveDown,
		onEnabledChange,
	}: Props = $props();

	const active = $derived(preamble.enabled && !textError && !scriptError);
	const scriptErrorNeedsEdit = $derived(
		scriptError !== undefined && !scriptError.startsWith('The combined preamble text'),
	);

	function projectPathBadgeLabel(count: number): string {
		if (count === 1) return m.preambles_project_path_badge_singular();
		return m.preambles_project_path_badge_plural({ count });
	}

	function tagFilterTitle(): string {
		if (preamble.tagFilter.mode === 'all') return m.preambles_tag_filter_all();
		return m.preambles_tag_filter_any();
	}
</script>

<article
	data-slot="preamble-row"
	class="rounded-md border border-border p-3 transition-colors {active
		? 'bg-card'
		: 'bg-muted/30'}"
>
	<div class="flex min-w-0 items-start gap-3">
		<div class="min-w-0 flex-1 space-y-2">
			<div class="flex min-w-0 flex-wrap items-center gap-2">
				<h3
					data-slot="preamble-row-title"
					class="min-w-0 truncate text-sm font-medium text-foreground"
					title={preamble.title}
				>
					{preamble.title}
				</h3>
				{#if preamble.kind === 'built-in'}
					<span
						data-slot="preamble-built-in"
						class="rounded-full bg-muted px-2 py-0.5 text-xs text-muted-foreground"
					>
						{m.preambles_built_in_badge()}
					</span>
				{/if}
				{#if preamble.scope.type === 'global'}
					<span class="rounded-full bg-accent px-2 py-0.5 text-xs text-accent-foreground">
						{m.preambles_global_badge()}
					</span>
				{:else}
					<span class="rounded-full bg-muted px-2 py-0.5 text-xs text-muted-foreground">
						{projectPathBadgeLabel(preamble.scope.rules.length)}
					</span>
				{/if}
				{#if !active}
					<span class="rounded-full bg-muted px-2 py-0.5 text-xs text-muted-foreground">
						{m.preambles_manual_only_badge()}
					</span>
				{/if}
			</div>
			<p class="line-clamp-2 whitespace-pre-wrap break-words text-xs text-muted-foreground">
				{preamble.script !== undefined ? m.preambles_script_python() : preamble.content}
			</p>
			{#if textError}
				<p data-slot="preamble-row-text-error" class="break-words text-xs text-destructive">
					{textError}
				</p>
			{:else if scriptError}
				<p data-slot="preamble-row-script-error" class="break-words text-xs text-destructive">
					{scriptErrorNeedsEdit ? m.preambles_script_outdated({ error: scriptError }) : scriptError}
				</p>
			{/if}
			{#if preamble.agentIds.length > 0 || preamble.tagFilter.tags.length > 0}
				<div
					class="flex flex-wrap items-center gap-1"
					data-slot="preamble-row-filters"
					title={preamble.tagFilter.tags.length > 0 ? tagFilterTitle() : undefined}
				>
					{#each preamble.agentIds as agentId (agentId)}
						<svelte:boundary>
							<span data-slot="preamble-row-agent-filter">
								<AgentPill {agentId} />
							</span>
							{#snippet failed()}
								<span class="text-xs text-muted-foreground">
									{m.preamble_selection_row_unavailable()}
								</span>
							{/snippet}
						</svelte:boundary>
					{/each}
					{#if preamble.tagFilter.tags.length > 0}
						<span class="contents" data-slot="preamble-row-tag-filters">
							{#each preamble.tagFilter.tags as tag (tag)}
								<svelte:boundary>
									<ColoredTag label={tag} autoColor />
									{#snippet failed()}
										<span class="text-xs text-muted-foreground">
											{m.preamble_selection_row_unavailable()}
										</span>
									{/snippet}
								</svelte:boundary>
							{/each}
						</span>
					{/if}
				</div>
			{/if}
			{#if preamble.scope.type === 'project-paths'}
				<ul class="space-y-1">
					{#each preamble.scope.rules as rule (rule.projectPath)}
						<li class="flex min-w-0 items-center gap-1.5 text-xs text-muted-foreground">
							<span class="min-w-0 truncate" title={rule.projectPath}>{rule.projectPath}</span>
							<span class="shrink-0 rounded bg-muted px-1.5 py-0.5">
								{rule.includeNested ? m.preambles_nested_badge() : m.preambles_exact_badge()}
							</span>
						</li>
					{/each}
				</ul>
			{/if}
		</div>
		<div class="grid shrink-0 grid-cols-2 gap-1 sm:flex sm:items-center">
			<Switch
				class={[
					'mx-auto mb-1 sm:col-span-1 sm:mb-0 sm:mr-1',
					preamble.script === undefined ? 'col-span-2' : 'self-center',
				]}
				checked={active}
				disabled={disabled || Boolean(scriptError || textError)}
				onCheckedChange={onEnabledChange}
				aria-label={active
					? m.preambles_exclude_from_defaults_toggle({ title: preamble.title })
					: m.preambles_include_by_default_toggle({ title: preamble.title })}
			/>
			{#if preamble.script !== undefined}
				<Button
					variant="ghost"
					size="icon-sm"
					onclick={onOpenStorage}
					{disabled}
					title={m.preamble_storage_open_named({ title: preamble.title })}
					aria-label={m.preamble_storage_open_named({ title: preamble.title })}
				>
					<Database class="h-4 w-4" />
				</Button>
			{/if}
			<Button
				variant="ghost"
				size="icon-sm"
				onclick={onMoveUp}
				disabled={disabled || reorderDisabled || index === 0}
				title={m.preambles_move_up_named({ title: preamble.title })}
				aria-label={m.preambles_move_up_named({ title: preamble.title })}
			>
				<ArrowUp class="h-4 w-4" />
			</Button>
			<Button
				variant="ghost"
				size="icon-sm"
				onclick={onMoveDown}
				disabled={disabled || reorderDisabled || index === total - 1}
				title={m.preambles_move_down_named({ title: preamble.title })}
				aria-label={m.preambles_move_down_named({ title: preamble.title })}
			>
				<ArrowDown class="h-4 w-4" />
			</Button>
			<Button
				variant="ghost"
				size="icon-sm"
				onclick={onEdit}
				{disabled}
				title={m.preambles_edit_named({ title: preamble.title })}
				aria-label={m.preambles_edit_named({ title: preamble.title })}
			>
				<Pencil class="h-4 w-4" />
			</Button>
			<Button
				variant="ghost"
				size="icon-sm"
				class="text-destructive hover:text-destructive"
				onclick={onRemove}
				{disabled}
				title={m.preambles_remove_named({ title: preamble.title })}
				aria-label={m.preambles_remove_named({ title: preamble.title })}
			>
				<Trash2 class="h-4 w-4" />
			</Button>
		</div>
	</div>
</article>
