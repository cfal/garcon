<script lang="ts" generics="T">
	import { tick, type Snippet } from 'svelte';
	import * as Dialog from '$lib/components/ui/dialog';
	import * as m from '$lib/paraglide/messages.js';
	import LazyContent from '$lib/components/shared/LazyContent.svelte';
	import SurfaceErrorState from '$lib/components/workspace/SurfaceErrorState.svelte';

	let {
		load,
		onClose,
		label,
		children,
	}: {
		load: () => Promise<T>;
		onClose?: () => void;
		label?: string;
		children: Snippet<[T]>;
	} = $props();

	const opener = typeof document === 'undefined' ? null : document.activeElement;

	function close(): void {
		if (!onClose) return;
		onClose();
		void tick().then(() => {
			if (opener instanceof HTMLElement && document.activeElement === document.body) opener.focus();
		});
	}
</script>

<LazyContent {load} onClose={onClose ? close : undefined} {children}>
	{#snippet error(actions)}
		<Dialog.Root open requestClose={close}>
			<Dialog.Content
				class="max-w-sm px-0 py-6"
				showCloseButton={false}
				escapeKeydownBehavior={onClose ? 'close' : 'ignore'}
				interactOutsideBehavior={onClose ? 'close' : 'ignore'}
			>
				<Dialog.Title class="sr-only">{label ?? actions.message}</Dialog.Title>
				<Dialog.Description class="sr-only">{actions.message}</Dialog.Description>
				<SurfaceErrorState {...actions} closeLabel={m.common_close()} />
			</Dialog.Content>
		</Dialog.Root>
	{/snippet}
</LazyContent>
