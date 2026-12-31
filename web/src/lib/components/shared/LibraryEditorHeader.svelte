<script lang="ts">
	import { Button } from '$lib/components/ui/button';
	import * as Dialog from '$lib/components/ui/dialog';
	import * as m from '$lib/paraglide/messages.js';
	import type { Snippet } from 'svelte';
	import LibraryHeader from './LibraryHeader.svelte';
	let {
		title,
		backLabel,
		onBack,
		changed,
		saved,
		blocked,
		saving,
		onSave,
		children,
	}: {
		title: string;
		backLabel: string;
		onBack: () => void;
		changed: boolean;
		saved: boolean;
		blocked: boolean;
		saving: boolean;
		onSave: () => void;
		children: Snippet;
	} = $props();
</script>

<LibraryHeader {backLabel} {onBack}>
	<Dialog.Title class="sr-only">{title}</Dialog.Title>
	{@render children()}
	<span class="hidden flex-1 text-xs text-muted-foreground sm:block"
		>{changed ? m.canvas_unsaved() : saved ? m.canvas_saved() : ''}</span
	>
	<Button size="sm" disabled={blocked} onclick={onSave}
		>{saving ? m.common_saving() : m.common_save()}</Button
	>
</LibraryHeader>
