<script lang="ts">
	import type { Component, Snippet } from 'svelte';
	import Ellipsis from '@lucide/svelte/icons/ellipsis';
	import {
		DropdownMenu,
		DropdownMenuContent,
		DropdownMenuItem,
		DropdownMenuSeparator,
		DropdownMenuTrigger,
	} from '$lib/components/ui/dropdown-menu';
	import { cn } from '$lib/utils/cn';
	import { createAnimationFrameResizeObserver } from '$lib/utils/animation-frame-resize-observer.js';
	import { buttonVariants } from '$lib/components/ui/button';
	import { selectVisibleSurfaceActionIds } from './responsive-surface-actions.js';

	export interface ResponsiveSurfaceAction {
		id: string;
		renderKey?: string;
		label: string;
		title?: string;
		icon: Component<{ class?: string }>;
		onclick: () => void;
		disabled?: boolean;
		busy?: boolean;
		priority?: number;
		showLabel?: boolean;
		variant?: 'ghost' | 'primary' | 'destructive';
		iconClass?: string;
		buttonClass?: string;
	}

	let {
		actions,
		menuLabel,
		menuContent,
		menuLeadingContent,
		menuIcon: MenuIcon = Ellipsis,
		menuButtonClass,
		class: className,
	}: {
		actions: readonly ResponsiveSurfaceAction[];
		menuLabel: string;
		menuContent?: Snippet<[readonly ResponsiveSurfaceAction[]]>;
		menuLeadingContent?: Snippet;
		menuIcon?: Component<{ class?: string }>;
		menuButtonClass?: string;
		class?: string;
	} = $props();

	const gap = 4;
	let root = $state<HTMLDivElement | null>(null);
	let measurementRail = $state<HTMLDivElement | null>(null);
	let menuTrigger = $state<HTMLElement | null>(null);
	let visibleActionIds = $state.raw<ReadonlySet<string> | null>(null);
	const visibleActions = $derived(
		visibleActionIds === null
			? actions
			: actions.filter((action) => visibleActionIds?.has(action.id)),
	);
	const overflowActions = $derived(
		visibleActionIds === null ? [] : actions.filter((action) => !visibleActionIds?.has(action.id)),
	);
	const hasPersistentMenuContent = $derived(Boolean(menuContent) || Boolean(menuLeadingContent));
	const showMenu = $derived(hasPersistentMenuContent || overflowActions.length > 0);
	const layoutKey = $derived(
		JSON.stringify(actions.map(({ id, renderKey, priority }) => [id, renderKey, priority])),
	);

	function actionClass(action: ResponsiveSurfaceAction): string {
		return cn(
			buttonVariants({ variant: action.variant === 'primary' ? 'default' : 'ghost', size: 'sm' }),
			'gap-1.5 px-2 has-[>svg]:px-2 text-xs',
			action.showLabel ? '' : 'w-8 px-0 has-[>svg]:px-0',
			action.variant === 'destructive' &&
				'text-destructive hover:bg-destructive/10 hover:text-destructive',
			(!action.variant || action.variant === 'ghost') &&
				'text-muted-foreground hover:bg-accent hover:text-foreground',
			action.buttonClass,
		);
	}

	function menuClass(): string {
		return cn(
			buttonVariants({ variant: 'ghost', size: 'icon-sm' }),
			'text-muted-foreground',
			menuButtonClass,
		);
	}

	function recompute(): void {
		const actionRoot = root;
		const rail = measurementRail;
		if (!actionRoot || !rail) return;
		const widths = new Map<string, number>();
		for (const element of rail.querySelectorAll<HTMLElement>('[data-surface-action-measure]')) {
			const id = element.dataset.surfaceActionMeasure;
			if (id) widths.set(id, element.getBoundingClientRect().width);
		}
		const menuButtonWidth =
			rail
				.querySelector<HTMLElement>('[data-surface-action-overflow-measure]')
				?.getBoundingClientRect().width ?? 0;
		const next = selectVisibleSurfaceActionIds({
			actions: actions.map(({ id, priority = 100 }) => ({ id, priority })),
			availableWidth: actionRoot.clientWidth,
			widths,
			menuButtonWidth,
			menuVisibility: hasPersistentMenuContent ? 'persistent' : 'overflow',
			gap,
		});
		if (visibleActionIds?.size === next.size && [...next].every((id) => visibleActionIds?.has(id)))
			return;
		visibleActionIds = next;
	}

	$effect(() => {
		layoutKey;
		hasPersistentMenuContent;
		const actionRoot = root;
		const rail = measurementRail;
		if (!actionRoot || !rail || typeof ResizeObserver === 'undefined') return;
		let disposed = false;
		const refresh = () => {
			if (!disposed) recompute();
		};
		const observer = createAnimationFrameResizeObserver(refresh);
		observer.observe(actionRoot);
		observer.observe(rail);
		for (const element of rail.querySelectorAll<HTMLElement>(
			'[data-surface-action-measure], [data-surface-action-overflow-measure]',
		)) {
			observer.observe(element);
		}
		queueMicrotask(refresh);
		return () => {
			disposed = true;
			observer.disconnect();
		};
	});
</script>

{#snippet actionButton(action: ResponsiveSurfaceAction, measurement = false)}
	{@const Icon = action.icon}
	<button
		type="button"
		class={actionClass(action)}
		onclick={measurement || action.busy ? undefined : action.onclick}
		disabled={action.disabled}
		aria-disabled={action.busy || undefined}
		aria-busy={action.busy || undefined}
		tabindex={measurement ? -1 : undefined}
		aria-label={action.label}
		title={action.title ?? action.label}
		data-surface-action-id={measurement ? undefined : action.id}
		data-surface-action-measure={measurement ? action.id : undefined}
	>
		<Icon class={cn('h-4 w-4', action.iconClass)} />
		{#if action.showLabel}<span class="min-w-0 truncate">{action.label}</span>{/if}
	</button>
{/snippet}

<div
	bind:this={root}
	class={cn(
		'relative flex min-w-8 flex-1 items-center justify-end gap-1 overflow-hidden',
		className,
	)}
	data-responsive-surface-actions
>
	{#each visibleActions as action (action.renderKey ?? action.id)}
		{@render actionButton(action)}
	{/each}
	{#if showMenu}
		<DropdownMenu>
			<DropdownMenuTrigger
				bind:ref={menuTrigger}
				class={menuClass()}
				aria-label={menuLabel}
				title={menuLabel}
				data-responsive-surface-menu-trigger
			>
				<MenuIcon class="h-4 w-4" />
			</DropdownMenuTrigger>
			<DropdownMenuContent
				align="end"
				class={hasPersistentMenuContent ? 'w-64' : 'w-56'}
				getFocusReturnTarget={() => menuTrigger}
			>
				{#if menuLeadingContent}
					{@render menuLeadingContent()}
					{#if overflowActions.length > 0 || menuContent}
						<DropdownMenuSeparator />
					{/if}
				{/if}
				{#if menuContent}
					{@render menuContent(overflowActions)}
				{:else}
					{#each overflowActions as action (action.renderKey ?? action.id)}
						{@const Icon = action.icon}
						<DropdownMenuItem
							variant={action.variant === 'destructive' ? 'destructive' : undefined}
							disabled={action.disabled || action.busy}
							aria-busy={action.busy || undefined}
							onclick={action.onclick}
						>
							<Icon class={cn('h-4 w-4', action.iconClass)} />
							<span class="min-w-0 truncate">{action.label}</span>
						</DropdownMenuItem>
					{/each}
				{/if}
			</DropdownMenuContent>
		</DropdownMenu>
	{/if}

	<div
		bind:this={measurementRail}
		class="pointer-events-none invisible absolute -left-[10000px] top-0 flex items-center gap-1"
		aria-hidden="true"
	>
		{#each actions as action (action.renderKey ?? action.id)}
			{@render actionButton(action, true)}
		{/each}
		<button type="button" tabindex="-1" class={menuClass()} data-surface-action-overflow-measure>
			<MenuIcon class="h-4 w-4" />
		</button>
	</div>
</div>
