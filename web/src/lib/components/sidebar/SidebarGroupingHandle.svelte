<script lang="ts">
	import ArrowDown from '@lucide/svelte/icons/arrow-down';
	import ArrowUp from '@lucide/svelte/icons/arrow-up';
	import GripVertical from '@lucide/svelte/icons/grip-vertical';
	import { Button } from '$lib/components/ui/button';
	import {
		DropdownMenu,
		DropdownMenuContent,
		DropdownMenuItem,
	} from '$lib/components/ui/dropdown-menu';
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
	let menuOpen = $state(false);

	function openMenu(event: MouseEvent) {
		if (drag.active) return;
		const followsDrag = drag.consumeSuppressedClick();
		if (event.detail === 0 || !followsDrag) menuOpen = true;
	}

	function moveByKeyboard(event: KeyboardEvent) {
		if (event.key !== 'ArrowUp' && event.key !== 'ArrowDown') return;
		event.preventDefault();
		onMove(event.key === 'ArrowUp' ? -1 : 1);
	}
</script>

<Button
	bind:ref={handle}
	variant="ghost"
	size="icon"
	class={[
		'scroll-my-2 touch-none text-muted-foreground select-none pointer-coarse:size-11',
		drag.active ? 'cursor-grabbing' : 'cursor-grab',
	]}
	data-grouping-handle
	aria-label={m.sidebar_group_reorder({ field: label })}
	aria-describedby={describedBy}
	aria-haspopup="menu"
	aria-expanded={menuOpen}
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
	onkeydown={moveByKeyboard}><GripVertical /></Button
>
<DropdownMenu bind:open={menuOpen}>
	<DropdownMenuContent
		align="start"
		customAnchor={handle}
		usePointerBackdrop
		aria-label={m.sidebar_group_reorder({ field: label })}
		getFocusReturnTarget={() => handle}
		onCloseAutoFocus={(event) => {
			event.preventDefault();
			handle?.focus({ preventScroll: true });
		}}
	>
		<DropdownMenuItem disabled={isFirst} onSelect={() => onMove(-1)}>
			<ArrowUp />{m.sidebar_move_up()}
		</DropdownMenuItem>
		<DropdownMenuItem disabled={isLast} onSelect={() => onMove(1)}>
			<ArrowDown />{m.sidebar_move_down()}
		</DropdownMenuItem>
	</DropdownMenuContent>
</DropdownMenu>
