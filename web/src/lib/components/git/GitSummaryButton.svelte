<script lang="ts">
	import { getAbortSignal, type Snippet } from 'svelte';
	import { TRAY_ACTION_BUTTON_CLASS } from '$lib/chat/composer/composer-status-bar';
	import GitCommitHorizontal from '@lucide/svelte/icons/git-commit-horizontal';
	import LoaderCircle from '@lucide/svelte/icons/loader-circle';
	import TriangleAlert from '@lucide/svelte/icons/triangle-alert';
	import { gitSummaryPresentation } from './git-summary-presentation';
	import { Tooltip } from 'bits-ui';
	import { getOptionalTransientLayers } from '$lib/context';
	import type { GitQuickSummaryReady } from '$lib/api/git.js';
	import * as m from '$lib/paraglide/messages.js';
	import { allocateTransientLayerId } from '$lib/workspace/transient-layer-id';

	interface Props {
		refreshIcon?: Snippet<[string]>;
		summary: GitQuickSummaryReady | null;
		isRefreshing: boolean;
		lastError?: string | null;
		onCommit: () => void;
		compact?: boolean;
		labelWidth?: number;
	}

	let { summary, isRefreshing, refreshIcon, lastError = null, onCommit, compact = false, labelWidth = $bindable(0) }: Props = $props();
	const transientLayers = getOptionalTransientLayers();
	const tooltipLayerId = allocateTransientLayerId('git-summary-tooltip');
	let tooltipOpen = $state(false);
	let tooltipTrigger = $state<HTMLButtonElement | null>(null);
	let tooltipContent = $state<HTMLElement | null>(null);
	$effect(() => {
		if (!tooltipOpen) return;
		window.addEventListener(
			'keydown',
			(event) => {
				if (event.key === 'Escape' && !event.isComposing && event.keyCode !== 229) {
					tooltipOpen = false;
				}
			},
			{ signal: getAbortSignal() },
		);
	});

	$effect(() => {
		if (!transientLayers || !tooltipOpen || !tooltipContent) return;
		return transientLayers.register({
			id: tooltipLayerId,
			kind: 'popover',
			modality: 'nonmodal',
			isOpen: () => tooltipOpen && tooltipTrigger === document.activeElement,
			element: () => tooltipContent,
			onEscape: () => {
				tooltipOpen = false;
				return true;
			},
			restoreFocus: () => {},
		});
	});
	const { lineStats, description } = $derived(gitSummaryPresentation(summary, lastError));
</script>

{#snippet commitIcon()}
	{#if refreshIcon}
		{@render refreshIcon('size-3.5')}
	{:else}
		<GitCommitHorizontal class="size-3.5" aria-hidden="true" />
	{/if}
{/snippet}

<div class="relative ml-auto flex shrink-0" data-git-summary-button>
	<Tooltip.Provider delayDuration={300}>
		<Tooltip.Root bind:open={tooltipOpen}>
			<Tooltip.Trigger
				bind:ref={tooltipTrigger}
				data-composer-control="commit"
				type="button"
				onclick={onCommit}
				aria-busy={isRefreshing}
				class="{TRAY_ACTION_BUTTON_CLASS} {compact ? 'w-[32px]' : 'px-2.5'} whitespace-nowrap font-medium {summary?.hasChanges
					? 'text-foreground'
					: 'text-muted-foreground'}"
			>
				<span class="sr-only">{m.git_changes_commit()}</span>
				{#if compact}
					{#if lastError}
						<TriangleAlert class="size-3.5 text-status-warning-muted-foreground" aria-hidden="true" />
					{:else if !summary}
						<LoaderCircle class="size-3.5 animate-spin" aria-hidden="true" />
					{:else}
						{@render commitIcon()}
					{/if}
				{/if}
				<span class={compact ? 'sr-only' : 'flex'}>
					<span class="inline-flex w-max items-center gap-1.5" bind:offsetWidth={labelWidth}>
						{#if !summary && !lastError}
							<LoaderCircle class="size-3.5 animate-spin" aria-hidden="true" />
						{:else if lineStats}
							<span class="inline-flex items-center gap-1 tabular-nums">
								{#if lineStats.additions > 0}
									<span class="text-git-added">
										{m.git_quick_status_additions({ count: lineStats.additions })}
									</span>
								{/if}
								{#if lineStats.additions > 0 && lineStats.deletions > 0}
									<span class="text-muted-foreground">/</span>
								{/if}
								{#if lineStats.deletions > 0}
									<span class="text-git-deleted">
										{m.git_quick_status_deletions({ count: lineStats.deletions })}
									</span>
								{/if}
							</span>
						{:else if !summary?.hasUntracked}
							{@render commitIcon()}
							{#if summary?.hasChanges}
								<span>{m.git_quick_status_changes()}</span>
							{/if}
						{/if}
						{#if summary?.hasUntracked}
							<span aria-hidden="true">?</span>
							{#if !lineStats}
								<span>{m.git_quick_status_new_files()}</span>
							{/if}
						{/if}
						{#if lastError}
							<TriangleAlert class="size-3.5 text-status-warning-muted-foreground" aria-hidden="true" />
							<span class="sr-only">{lastError}</span>
						{/if}
					</span>
				</span>
			</Tooltip.Trigger>
			<Tooltip.Portal>
				<Tooltip.Content
					data-slot="git-summary-tooltip"
					bind:ref={tooltipContent}
					role="tooltip"
					side="top"
					align="end"
					sideOffset={4}
					collisionPadding={16}
					class="z-50 max-w-[min(24rem,calc(var(--app-width,100vw)-2rem))] whitespace-normal break-words rounded-md border border-border bg-popover px-2 py-1 text-xs text-popover-foreground shadow-md"
				>
					{description}
				</Tooltip.Content>
			</Tooltip.Portal>
		</Tooltip.Root>
	</Tooltip.Provider>
</div>
