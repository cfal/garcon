<script lang="ts">
	import ArrowDown from '@lucide/svelte/icons/arrow-down';
	import ArrowUp from '@lucide/svelte/icons/arrow-up';
	import GripVertical from '@lucide/svelte/icons/grip-vertical';
	import { buttonVariants } from '$lib/components/ui/button';
	import {
		DropdownMenu,
		DropdownMenuContent,
		DropdownMenuItem,
		DropdownMenuTrigger,
	} from '$lib/components/ui/dropdown-menu';
	import { cn } from '$lib/utils/cn.js';
	import type { SidebarGroupingField } from '$lib/sidebar/display/sidebar-preferences';
	import * as m from '$lib/paraglide/messages.js';
	import type { SidebarGroupingDragState } from './SidebarGroupingDragState.svelte.js';

	let {
		field,
		label,
		describedBy,
		isFirst,
		isLast,
		drag,
		onMove,
	}: {
		field: SidebarGroupingField;
		label: string;
		describedBy: string;
		isFirst: boolean;
		isLast: boolean;
		drag: SidebarGroupingDragState;
		onMove: (direction: -1 | 1) => void;
	} = $props();

	let handle = $state<HTMLElement | null>(null);
	let menuContent = $state<HTMLElement | null>(null);
	let menuOpen = $state(false);
	let returnFocusAfterBackdrop = false;

	$effect(() => {
		if (!menuOpen || !handle) return;
		const trigger = handle;
		const keepVisible = () => {
			if (trigger.isConnected) trigger.scrollIntoView({ block: 'nearest' });
		};
		window.addEventListener('resize', keepVisible, { passive: true });
		return () => window.removeEventListener('resize', keepVisible);
	});

	function openMenu(event: MouseEvent) {
		if (drag.tracking) return;
		const followsDrag = drag.consumeSuppressedClick();
		if (event.detail !== 0 && followsDrag) return;
		if (!menuOpen) handle?.scrollIntoView({ block: 'nearest' });
		menuOpen = !menuOpen;
	}

	function moveByKeyboard(event: KeyboardEvent) {
		if (menuOpen) return;
		if (event.key !== 'ArrowUp' && event.key !== 'ArrowDown') return;
		event.preventDefault();
		if (drag.tracking) return;
		onMove(event.key === 'ArrowUp' ? -1 : 1);
	}

	function selectMove(direction: -1 | 1) {
		if (!menuOpen) return;
		menuOpen = false;
		onMove(direction);
	}
</script>

<DropdownMenu bind:open={menuOpen}>
	<DropdownMenuTrigger bind:ref={handle}>
		{#snippet child({ props })}
			<button
				{...props}
				type="button"
				class={cn(
					buttonVariants({ variant: 'ghost', size: 'icon' }),
					'scroll-my-2 touch-none text-muted-foreground select-none pointer-coarse:size-11',
					drag.active ? 'cursor-grabbing' : 'cursor-grab',
				)}
				data-grouping-handle
				aria-label={m.sidebar_group_reorder({ field: label })}
				aria-describedby={describedBy}
				aria-keyshortcuts="ArrowUp ArrowDown"
				title={m.sidebar_group_reorder_help()}
				onpointerdown={(event) => {
					if (!menuOpen) drag.start(event, field);
				}}
				onpointermove={(event) => drag.move(event)}
				onpointerup={(event) => drag.drop(event)}
				onpointercancel={(event) => drag.interrupt(event)}
				onlostpointercapture={(event) => drag.interrupt(event)}
				onclick={openMenu}
				onkeydown={moveByKeyboard}><GripVertical /></button
			>
		{/snippet}
	</DropdownMenuTrigger>
	<DropdownMenuContent
		bind:ref={menuContent}
		align="start"
		usePointerBackdrop
		aria-label={m.sidebar_group_reorder({ field: label })}
		getFocusReturnTarget={() => handle}
		onOpenAutoFocus={(event) => {
			event.preventDefault();
			menuContent?.focus({ preventScroll: true });
		}}
		onInteractOutside={(event) => {
			returnFocusAfterBackdrop =
				event.target instanceof Element &&
				event.target.matches('[data-slot="dropdown-menu-backdrop"]');
		}}
		onCloseAutoFocus={(event) => {
			if (!returnFocusAfterBackdrop) return;
			returnFocusAfterBackdrop = false;
			event.preventDefault();
			handle?.focus({ preventScroll: true });
		}}
	>
		<DropdownMenuItem disabled={isFirst} onSelect={() => selectMove(-1)}>
			<ArrowUp />{m.sidebar_move_up()}
		</DropdownMenuItem>
		<DropdownMenuItem disabled={isLast} onSelect={() => selectMove(1)}>
			<ArrowDown />{m.sidebar_move_down()}
		</DropdownMenuItem>
	</DropdownMenuContent>
</DropdownMenu>
