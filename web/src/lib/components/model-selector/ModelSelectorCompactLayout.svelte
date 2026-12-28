<script lang="ts">
	import ArrowLeft from '@lucide/svelte/icons/arrow-left';
	import Check from '@lucide/svelte/icons/check';
	import { cn } from '$lib/utils/cn.js';
	import * as m from '$lib/paraglide/messages.js';
	import type { SessionAgentId } from '$lib/chat/sessions/chat-session-types';
	import ModelSelectorSearchInput from './ModelSelectorSearchInput.svelte';
	import type { ModelSelectorState } from './model-selector-state.svelte';
	import type { ModelSelectorRecentOption } from './model-selector-types';
	import VirtualModelList from './VirtualModelList.svelte';
	import ModelSelectorExecutorPicker from './ModelSelectorExecutorPicker.svelte';
	import ModelSelectorCatalogLoading from './ModelSelectorCatalogLoading.svelte';

	type CompactPane = 'executor' | 'menu' | 'recent' | 'agent' | 'source' | 'model' | 'effort';

	interface Props {
		selector: ModelSelectorState;
		showAgent: boolean;
		showSource: boolean;
		modelListId: string;
		onCancel: () => void;
		onDone: () => void;
	}

	let { selector, showAgent, showSource, modelListId, onCancel, onDone }: Props = $props();

	let pane = $state<CompactPane>(firstPane());
	let inputRef = $state<HTMLInputElement | null>(null);
	let effortPaneRef = $state<HTMLDivElement | null>(null);
	let activeOptionId = $state<string | undefined>(undefined);
	let visiblePageSize = $state(6);
	let wasOpen = false;
	let previousExecutorId: string | null = null;

	const hasFilteredModels = $derived(selector.filteredModelRows.items.length > 0);
	const canFinish = $derived(
		Boolean(selector.currentModelValue) &&
			(!selector.effortSelectionEnabled || Boolean(selector.thinkingMode)),
	);
	const showCurrentSource = $derived(selector.shouldShowSourcePicker);
	const previousPane = $derived.by<CompactPane | null>(() => {
		if (pane === 'executor') return null;
		const first = selector.showExecutorPicker ? 'executor' : null;
		if (pane === 'menu') return first;
		if (pane === 'recent') return 'menu';
		if (pane === 'agent') return selector.recentOptions.length > 0 ? 'menu' : first;
		if (pane === 'source') return showAgent ? 'agent' : first;
		if (pane === 'model') {
			if (shouldShowSourcePaneFor(selector.agentId)) return 'source';
			if (showAgent) return selector.recentOptions.length > 0 ? 'menu' : 'agent';
			return first;
		}
		if (pane === 'effort') return 'model';
		return null;
	});
	const headerTitle = $derived.by(() => {
		if (pane === 'executor') return 'Executor';
		if (pane === 'menu') return selector.selectionLabel;
		if (pane === 'recent') return m.model_selector_recent_models();
		if (pane === 'agent') return m.model_selector_agent();
		if (pane === 'source') return m.model_selector_provider_title({ agent: selector.agentLabel });
		const parts = [
			showAgent || showCurrentSource ? selector.agentLabel : '',
			showCurrentSource ? selector.source?.label : '',
			pane === 'effort' ? selector.selectedModelLabel : '',
		].filter(Boolean);
		return parts.length > 0 ? parts.join(' / ') : selector.selectionLabel;
	});
	const headerSubtitle = $derived.by(() => {
		if (pane === 'executor') return '';
		if (pane === 'menu') return '';
		if (pane === 'recent') return '';
		if (pane === 'agent') return '';
		if (pane === 'source') return '';
		return pane === 'effort' ? m.model_selector_effort() : selector.selectionLabel;
	});

	$effect(() => {
		const openNow = selector.open;
		const executorId = selector.executorId;
		const executorChanged = executorId !== previousExecutorId;
		const executorPaneUnavailable = pane === 'executor' && !selector.showExecutorPicker;
		if (openNow && !wasOpen) pane = firstPane();
		else if (openNow && (executorChanged || executorPaneUnavailable)) pane = firstModelPane();
		wasOpen = openNow;
		previousExecutorId = executorId;
	});

	$effect(() => {
		if (!selector.open || pane !== 'model') return;
		const frame = requestAnimationFrame(() => inputRef?.focus());
		return () => cancelAnimationFrame(frame);
	});

	$effect(() => {
		if (!selector.open || pane !== 'effort') return;
		const frame = requestAnimationFrame(() => {
			const selectedOption = effortPaneRef?.querySelector<HTMLButtonElement>(
				'button[aria-pressed="true"]',
			);
			selectedOption?.focus();
		});
		return () => cancelAnimationFrame(frame);
	});

	$effect(() => {
		if (hasFilteredModels) return;
		activeOptionId = undefined;
	});

	function firstPane(): CompactPane {
		if (selector.query) return 'model';
		if (selector.showExecutorPicker && !selector.currentModelValue) return 'executor';
		return firstModelPane();
	}

	function firstModelPane(): CompactPane {
		if (selector.isRecentsPaneActive && selector.recentOptions.length > 0) return 'recent';
		if (selector.currentModelValue) return 'model';
		if (selector.recentOptions.length > 0 && showAgent) return 'menu';
		if (showAgent) return 'agent';
		if (shouldShowSourcePaneFor(selector.agentId)) return 'source';
		return 'model';
	}

	function shouldShowSourcePaneFor(agentId: SessionAgentId): boolean {
		return showSource && selector.sourcesFor(agentId).length > 1;
	}

	function paneAfterAgent(agentId: SessionAgentId): CompactPane {
		if (shouldShowSourcePaneFor(agentId)) return 'source';
		return 'model';
	}

	function handleAgentSelect(agentId: SessionAgentId): void {
		selector.selectAgent(agentId);
		pane = paneAfterAgent(agentId);
	}

	function handleExecutorSelect(executorId: string): void {
		void selector.selectExecutor(executorId);
		pane = firstModelPane();
	}

	function handleSourceSelect(sourceKey: string): void {
		selector.selectSource(sourceKey);
		pane = 'model';
	}

	function handleBack(): void {
		if (!previousPane) return;
		selector.showBrowsePane();
		pane = previousPane;
	}

	function showRecents(): void {
		selector.showRecentsPane();
		pane = 'recent';
	}

	function handleModelInputKeydown(event: KeyboardEvent): void {
		if (event.key === 'Escape') {
			event.preventDefault();
			event.stopPropagation();
			onCancel();
			return;
		}
		if (!selector.handleModelKeydown(event, visiblePageSize)) return;
		if (event.key === 'Enter' && selector.effortSelectionEnabled && selector.open) {
			pane = 'effort';
		}
		event.preventDefault();
		event.stopPropagation();
	}

	function handleModelListMetrics(metrics: {
		activeOptionId: string | undefined;
		visiblePageSize: number;
	}): void {
		activeOptionId = metrics.activeOptionId;
		visiblePageSize = metrics.visiblePageSize;
	}

	function handleModelSelect(modelValue: string): void {
		selector.selectModel(modelValue);
		if (selector.effortSelectionEnabled && selector.open) pane = 'effort';
	}

	function handleRecentSelect(recent: ModelSelectorRecentOption): void {
		selector.selectRecent(recent);
		if (selector.effortSelectionEnabled && selector.open) pane = 'effort';
	}
</script>

{#snippet agentGroups()}
	{#each selector.agentGroups as group (group.id)}
		<div
			data-slot="model-selector-agent-group"
			data-group={group.id}
			class="px-2 py-1.5 text-xs font-medium text-muted-foreground"
		>
			{group.label}
		</div>
		<div class="space-y-1">
			{#each group.options as option (option.value)}
				<button
					type="button"
					class={cn(
						'flex min-h-11 w-full touch-pan-y items-center gap-2 rounded-sm px-2 text-left text-sm outline-none transition-colors hover:bg-accent hover:text-accent-foreground focus-visible:ring-2 focus-visible:ring-ring',
						option.value === selector.agentId && 'bg-accent text-accent-foreground',
					)}
					aria-pressed={option.value === selector.agentId}
					onclick={() => handleAgentSelect(option.value)}
				>
					<span class="min-w-0 flex-1">
						<span class="block truncate font-medium">{option.label}</span>
						{#if option.description}
							<span class="block truncate text-xs text-muted-foreground">{option.description}</span>
						{/if}
					</span>
				</button>
			{/each}
		</div>
	{/each}
{/snippet}

<div data-slot="model-selector-compact" class="flex h-full min-h-0 min-w-0 max-w-full flex-col">
	<header class="flex min-h-12 shrink-0 items-center gap-2 border-b border-border px-3">
		<div class="min-w-0 flex-1">
			<div
				data-slot="model-selector-compact-title"
				class="truncate text-sm font-medium text-foreground"
			>
				{headerTitle}
			</div>
			{#if headerSubtitle}
				<div
					data-slot="model-selector-compact-subtitle"
					class="truncate text-xs text-muted-foreground"
				>
					{headerSubtitle}
				</div>
			{/if}
		</div>
	</header>

	<div data-slot="model-selector-compact-pane" class="flex min-h-0 flex-1 flex-col">
		{#if pane === 'executor'}
			<ModelSelectorExecutorPicker {selector} onSelect={handleExecutorSelect} />
		{:else if pane === 'menu'}
			<div
				class="min-h-0 flex-1 touch-pan-y overflow-y-auto overscroll-contain p-1 [-webkit-overflow-scrolling:touch]"
			>
				{#if selector.isCatalogLoading && selector.recentOptions.length === 0 && selector.selectableAgentIds.length === 0}
					<ModelSelectorCatalogLoading />
				{/if}
				{#if selector.recentOptions.length > 0}
					<button
						type="button"
						class="flex min-h-11 w-full touch-pan-y items-center gap-2 rounded-sm px-2 text-left text-sm outline-none transition-colors hover:bg-accent hover:text-accent-foreground focus-visible:ring-2 focus-visible:ring-ring"
						onclick={showRecents}
					>
						<span class="min-w-0 flex-1 truncate font-medium">
							{m.model_selector_recents()}
						</span>
					</button>
				{/if}
				{@render agentGroups()}
			</div>
		{:else if pane === 'recent'}
			<div
				class="min-h-0 flex-1 touch-pan-y overflow-y-auto overscroll-contain p-1 [-webkit-overflow-scrolling:touch]"
			>
				{#if selector.isCatalogLoading && selector.recentOptions.length === 0}
					<ModelSelectorCatalogLoading />
				{/if}
				{#each selector.recentOptions as recent (recent.id)}
					{@const recentSelected = selector.isRecentSelected(recent)}
					<button
						type="button"
						title={recent.displayLabel}
						class={cn(
							'flex min-h-12 w-full touch-pan-y items-center gap-2 rounded-sm px-2 text-left text-sm outline-none transition-colors hover:bg-accent hover:text-accent-foreground focus-visible:ring-2 focus-visible:ring-ring',
							recentSelected && 'bg-accent text-accent-foreground',
						)}
						aria-pressed={recentSelected}
						onclick={() => handleRecentSelect(recent)}
					>
						<span class="min-w-0 flex-1 truncate">{recent.displayLabel}</span>
						{#if recentSelected}
							<Check class="size-4 shrink-0" />
						{/if}
					</button>
				{/each}
			</div>
		{:else if pane === 'agent'}
			<div
				class="min-h-0 flex-1 touch-pan-y overflow-y-auto overscroll-contain p-1 [-webkit-overflow-scrolling:touch]"
			>
				{#if selector.isCatalogLoading && selector.selectableAgentIds.length === 0}
					<ModelSelectorCatalogLoading />
				{/if}
				{@render agentGroups()}
			</div>
		{:else if pane === 'source'}
			<div
				class="min-h-0 flex-1 touch-pan-y overflow-y-auto overscroll-contain p-1 [-webkit-overflow-scrolling:touch]"
			>
				{#if selector.isCatalogLoading && selector.sources.length === 0}
					<ModelSelectorCatalogLoading />
				{/if}
				{#each selector.sources as source (source.key)}
					<button
						type="button"
						title={source.description ? `${source.label} - ${source.description}` : source.label}
						class={cn(
							'flex min-h-11 w-full touch-pan-y items-center gap-2 rounded-sm px-2 text-left text-sm outline-none transition-colors hover:bg-accent hover:text-accent-foreground focus-visible:ring-2 focus-visible:ring-ring',
							source.key === selector.sourceKey && 'bg-accent text-accent-foreground',
						)}
						aria-pressed={source.key === selector.sourceKey}
						onclick={() => handleSourceSelect(source.key)}
					>
						<span class="min-w-0 flex-1">
							<span class="block truncate font-medium">{source.label}</span>
						</span>
					</button>
				{/each}
			</div>
		{:else if pane === 'effort'}
			<div
				bind:this={effortPaneRef}
				class="min-h-0 flex-1 touch-pan-y overflow-y-auto overscroll-contain p-1 [-webkit-overflow-scrolling:touch]"
			>
				{#each selector.thinkingModeOptions as option (option.id)}
					<button
						type="button"
						class={cn(
							'flex min-h-12 w-full items-start gap-2 rounded-sm px-2 py-2 text-left text-base outline-none transition-colors hover:bg-accent hover:text-accent-foreground focus-visible:ring-2 focus-visible:ring-ring',
							option.id === selector.thinkingMode && 'bg-accent text-accent-foreground',
						)}
						aria-pressed={option.id === selector.thinkingMode}
						onclick={() => selector.selectThinkingMode(option.id)}
					>
						<span class="min-w-0 flex-1">
							<span class="block font-medium">{option.label}</span>
							<span class="block text-sm text-muted-foreground">{option.description}</span>
						</span>
						{#if option.id === selector.thinkingMode}
							<Check class="mt-0.5 size-4 shrink-0" />
						{/if}
					</button>
				{/each}
			</div>
		{:else}
			<ModelSelectorSearchInput
				{selector}
				{modelListId}
				{activeOptionId}
				bind:ref={inputRef}
				onKeydown={handleModelInputKeydown}
			/>
			{#if !hasFilteredModels}
				{#if selector.isCatalogLoading && selector.availableModels.length === 0}
					<ModelSelectorCatalogLoading />
				{:else}
					<div class="px-3 py-8 text-center text-sm text-muted-foreground">
						{selector.availableModels.length === 0
							? m.model_selector_no_models()
							: m.model_selector_no_results()}
					</div>
				{/if}
			{:else}
				<VirtualModelList
					listId={modelListId}
					ariaLabel={selector.selectionLabel}
					rows={selector.filteredModelRows.items}
					selectedValue={selector.committedModelValueForVisibleRows}
					activeIndex={selector.activeModelIndex}
					onActiveIndexChange={(index) => selector.setActiveModelIndex(index)}
					onSelect={handleModelSelect}
					onMetricsChange={handleModelListMetrics}
				/>
			{/if}
		{/if}
	</div>

	<footer
		data-slot="model-selector-compact-footer"
		class="flex min-h-12 min-w-0 shrink-0 items-center gap-2 border-t border-border px-2"
	>
		{#if previousPane}
			<button
				type="button"
				class="inline-flex h-8 items-center gap-1.5 rounded-md px-3 text-sm text-muted-foreground transition-colors hover:bg-accent hover:text-accent-foreground focus-visible:ring-2 focus-visible:ring-ring"
				onclick={handleBack}
			>
				<ArrowLeft class="size-4" />
				{m.model_selector_back()}
			</button>
		{/if}
		<div class="ml-auto flex min-w-0 items-center gap-2">
			<button
				type="button"
				class="inline-flex h-8 items-center rounded-md px-3 text-sm text-muted-foreground transition-colors hover:bg-accent hover:text-accent-foreground focus-visible:ring-2 focus-visible:ring-ring"
				onclick={onCancel}
			>
				{m.model_selector_cancel()}
			</button>
			<button
				type="button"
				disabled={!canFinish}
				class="inline-flex h-8 items-center rounded-md bg-primary px-3 text-sm font-medium text-primary-foreground transition-colors hover:bg-primary/90 disabled:cursor-not-allowed disabled:opacity-50 focus-visible:ring-2 focus-visible:ring-ring"
				onclick={onDone}
			>
				{m.model_selector_done()}
			</button>
		</div>
	</footer>
</div>
