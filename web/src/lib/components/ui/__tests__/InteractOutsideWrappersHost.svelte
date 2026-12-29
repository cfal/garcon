<script lang="ts">
	import * as Dialog from '../dialog';
	import * as Popover from '../popover';
	import * as Select from '../select';
	import { DropdownMenu, DropdownMenuContent, DropdownMenuTrigger } from '../dropdown-menu';
	import { ContextMenu, ContextMenuContent, ContextMenuTrigger } from '../context-menu';

	let { kind, onInteractOutside }: {
		kind: 'dialog' | 'popover' | 'dropdown-menu' | 'context-menu' | 'select';
		onInteractOutside: (event: PointerEvent) => void;
	} = $props();
	let open = $state(true);
</script>

<button type="button">Outside</button>
{#if kind === 'dialog'}
	<Dialog.Root bind:open>
		<Dialog.Content {onInteractOutside}>
			<Dialog.Title>Preferences</Dialog.Title>
			<label><input type="checkbox" /> Enable</label>
		</Dialog.Content>
	</Dialog.Root>
{:else if kind === 'popover'}
	<Popover.Root bind:open>
		<Popover.Trigger>Trigger</Popover.Trigger>
		<Popover.Content {onInteractOutside}>Inside</Popover.Content>
	</Popover.Root>
{:else if kind === 'dropdown-menu'}
	<DropdownMenu bind:open>
		<DropdownMenuTrigger>Trigger</DropdownMenuTrigger>
		<DropdownMenuContent {onInteractOutside}>Inside</DropdownMenuContent>
	</DropdownMenu>
{:else if kind === 'context-menu'}
	<ContextMenu bind:open>
		<ContextMenuTrigger>Trigger</ContextMenuTrigger>
		<ContextMenuContent {onInteractOutside}>Inside</ContextMenuContent>
	</ContextMenu>
{:else}
	<Select.Root type="single" bind:open>
		<Select.Trigger>Trigger</Select.Trigger>
		<Select.Content {onInteractOutside}>
			<Select.Item value="inside">Inside</Select.Item>
		</Select.Content>
	</Select.Root>
{/if}
