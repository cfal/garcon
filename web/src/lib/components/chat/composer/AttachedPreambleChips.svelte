<script lang="ts">
	import X from '@lucide/svelte/icons/x';
	import type { NamedPreamble } from '$lib/chat/composer/chat-draft-store.svelte.js';
	import * as m from '$lib/paraglide/messages.js';
	import { SCRIPT_TAG_CLASSES, TEXT_PREAMBLE_TAG_CLASSES } from '$lib/utils/tag-colors.js';
	import PreambleKindIcon from '$lib/components/preambles/PreambleKindIcon.svelte';

	export interface AttachedPreambleProblem {
		readonly ids: readonly string[];
		readonly text: string;
		readonly action?: { readonly label: string; readonly run: () => void };
	}

	interface Props {
		preambles: readonly (NamedPreamble & { script: boolean })[];
		label?: string;
		problem?: AttachedPreambleProblem | null;
		disabled?: boolean;
		onRemove: (id: string) => void;
	}

	let { preambles, label, problem = null, disabled = false, onRemove }: Props = $props();
	let list = $state<HTMLElement | null>(null);

	let shown = 0;

	$effect(() => {
		const count = preambles.length;
		if (list && count > shown) list.scrollTop = list.scrollHeight;
		shown = count;
	});
</script>

<div aria-live="polite" aria-atomic="true" class="contents">
	{#if preambles.length > 0}
		<div
			class={['flex min-w-0 gap-x-1.5 gap-y-1 px-4 pt-3', !label && 'flex-wrap items-center']}
			data-slot="attached-preambles"
		>
			{#if label}<span class="shrink-0 py-1 text-xs text-muted-foreground">{label}</span>{/if}
			<div
				bind:this={list}
				data-slot="attached-preamble-list"
				class={[
					'-m-1 flex max-h-28 min-w-0 flex-wrap items-center gap-1.5 overflow-x-hidden overflow-y-auto overscroll-contain p-1 max-sm:max-h-22 sm:pointer-coarse:max-h-31',
					label && 'flex-1',
				]}
			>
				{#each preambles as { id, name, script } (id)}
					<span
						data-slot="attached-preamble"
						class={[
							'inline-flex min-w-0 max-w-full items-center gap-0.5 rounded-full border pl-2 pr-0.5 text-xs',
							problem?.ids.includes(id)
								? 'border-status-warning-border bg-status-warning/10 text-status-warning-muted-foreground'
								: script
									? SCRIPT_TAG_CLASSES
									: TEXT_PREAMBLE_TAG_CLASSES,
						]}
					>
						<PreambleKindIcon {id} {script} class="mr-1 size-3.5 shrink-0" />
						<span class="max-w-48 truncate" title={name}>{name}</span>
						<button
							type="button"
							class="relative flex size-6 shrink-0 items-center justify-center rounded-full opacity-70 hover:bg-background hover:opacity-100 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring disabled:opacity-50 pointer-coarse:size-7 pointer-coarse:before:absolute pointer-coarse:before:-inset-x-1 pointer-coarse:before:-inset-y-1"
							aria-label={m.preamble_selection_remove({ title: name })}
							title={m.preamble_selection_remove({ title: name })}
							{disabled}
							onclick={() => onRemove(id)}
						>
							<X class="size-3.5" aria-hidden="true" />
						</button>
					</span>
				{/each}
			</div>
			{#if problem}
				<span class="text-xs text-status-warning-muted-foreground">
					{problem.text}
					{#if problem.action}
						<button
							type="button"
							class="ml-0.5 text-foreground underline underline-offset-2 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
							onclick={problem.action.run}>{problem.action.label}</button
						>
					{/if}
				</span>
			{/if}
		</div>
	{/if}
</div>
