<script lang="ts">
	import { untrack, type Snippet } from 'svelte';
	import { MediaQuery } from 'svelte/reactivity';
	import {
		DropdownMenuSub,
		DropdownMenuSubContent,
		DropdownMenuSubTrigger,
	} from '$lib/components/ui/dropdown-menu';
	import { getOptionalTransientLayers } from '$lib/context';
	import ComposerMenuHeading from './ComposerMenuHeading.svelte';
	import MenuValueLabel from './MenuValueLabel.svelte';

	let {
		id,
		name,
		label,
		value,
		disabled,
		align,
		side,
		icon,
		children,
		contentClass = '',
		resetKey,
		revision,
		onOpenChange,
		onOpenAutoFocus,
	}: {
		id: string;
		name: string;
		label: string;
		value: string;
		disabled: boolean;
		align: 'start' | 'end';
		side: 'top' | 'bottom';
		icon: Snippet;
		children: Snippet;
		contentClass?: string;
		resetKey?: string | number;
		revision?: string | number;
		onOpenChange?: (open: boolean) => void;
		onOpenAutoFocus?: (event: Event) => void;
	} = $props();
	const narrowViewport = new MediaQuery('(max-width: 640px)');
	const layers = getOptionalTransientLayers();
	const layerId = $props.id();
	let open = $state(false);
	let trigger = $state<HTMLElement | null>(null);
	let content = $state<HTMLElement | null>(null);
	let previousResetKey = untrack(() => resetKey);
	let previousRevision = untrack(() => revision);

	function closeLevel(): boolean {
		open = false;
		return true;
	}

	function restoreFocus(): void {
		trigger?.focus({ preventScroll: true });
	}

	$effect.pre(() => {
		const changed = resetKey !== previousResetKey ||
			(previousRevision !== undefined && previousRevision !== revision);
		previousResetKey = resetKey;
		previousRevision = revision;
		if (!changed || !open) return;
		if (content?.contains(document.activeElement)) restoreFocus();
		closeLevel();
	});

	$effect(() => {
		if (!open || !content || !layers) return;
		return layers.register({
			id: layerId,
			kind: 'menu',
			modality: 'nonmodal',
			isOpen: () => open,
			element: () => content,
			onEscape: closeLevel,
			restoreFocus,
		});
	});
</script>

<DropdownMenuSub bind:open {onOpenChange}>
	<DropdownMenuSubTrigger
		bind:ref={trigger}
		{disabled}
		class="group"
		textValue={label}
		aria-label={name}
		data-composer-control={id}
	>
		{@render icon()}
		<MenuValueLabel {label} {value} />
	</DropdownMenuSubTrigger>
	<DropdownMenuSubContent
		bind:ref={content}
		aria-label={label}
		{onOpenAutoFocus}
		side={narrowViewport.current ? side : 'right'}
		{align}
		collisionPadding={8}
		escapeKeydownBehavior="close"
		onEscapeKeydown={(event) => {
			event.preventDefault();
			closeLevel();
			restoreFocus();
		}}
		class="max-h-(--bits-menu-content-available-height) overflow-y-auto {contentClass}"
	>
		<ComposerMenuHeading {label} />
		{@render children()}
	</DropdownMenuSubContent>
</DropdownMenuSub>
