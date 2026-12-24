<script lang="ts">
	import { onDestroy, untrack } from 'svelte';
	import { WORKFLOW_RUN_NAME_MAX_BYTES, normalizeWorkflowRunName } from '$shared/workflow-types';
	import * as m from '$lib/paraglide/messages.js';
	import * as Dialog from '$lib/components/ui/dialog';
	import { Button } from '$lib/components/ui/button';
	import { createRandomId } from '$lib/utils/random-id.js';

	let {
		runName,
		requestId,
		blocked = false,
		onconfirm,
		onclose,
	}: {
		runName: string;
		requestId: string;
		blocked?: boolean;
		onconfirm: (name: string, requestId: string) => Promise<void>;
		onclose: () => void;
	} = $props();

	const idPrefix = $props.id();
	const sizeErrorId = `${idPrefix}-size`;
	const saveErrorId = `${idPrefix}-save`;
	let value = $state(untrack(() => runName));
	let input = $state<HTMLInputElement | null>(null);
	let saving = $state(false);
	let saveError = $state<string | null>(null);
	let attempt: { name: string; requestId: string } | null = null;
	let mounted = true;
	let name = $derived(normalizeWorkflowRunName(value));
	let tooLong = $derived(value.trim().length > 0 && name === null);
	let canSave = $derived(name !== null && !blocked && !saving);
	let describedBy = $derived(
		[tooLong ? sizeErrorId : null, saveError ? saveErrorId : null].filter(Boolean).join(' ') ||
			undefined,
	);

	onDestroy(() => {
		mounted = false;
	});

	$effect(() => {
		if (!input) return;
		input.focus();
		input.setSelectionRange(0, input.value.length);
	});

	function requestIdFor(name: string): string {
		if (attempt?.name === name) return attempt.requestId;
		attempt = { name, requestId: attempt === null ? requestId : createRandomId() };
		return attempt.requestId;
	}

	async function submit(): Promise<void> {
		if (!canSave || name === null) return;
		const submitted = name;
		saving = true;
		saveError = null;
		try {
			await onconfirm(submitted, requestIdFor(submitted));
			if (mounted) onclose();
		} catch (cause) {
			if (mounted) {
				saveError = cause instanceof Error && cause.message ? cause.message : m.sidebar_run_error();
			}
		} finally {
			if (mounted) saving = false;
		}
	}

	function handleKeydown(event: KeyboardEvent): void {
		if (event.isComposing || event.keyCode === 229) return;
		if (event.key === 'Enter') void submit();
		else if (event.key === 'Escape') {
			event.preventDefault();
			event.stopPropagation();
			if (!saving) onclose();
		}
	}

	function requestClose(): void {
		if (!saving) onclose();
	}
</script>

<Dialog.Root open {requestClose}>
	<Dialog.Content data-sidebar-run-rename>
		<Dialog.Header>
			<Dialog.Title>{m.sidebar_run_rename()}</Dialog.Title>
			<input
				bind:this={input}
				type="text"
				bind:value
				maxlength={WORKFLOW_RUN_NAME_MAX_BYTES}
				autocomplete="off"
				aria-label={m.sidebar_run_rename()}
				aria-invalid={tooLong}
				aria-describedby={describedBy}
				onkeydown={handleKeydown}
				class="w-full px-3 py-2 text-base sm:pointer-fine:text-sm border border-border rounded-lg bg-background text-foreground focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-primary/20 focus-visible:border-primary"
			/>
			{#if tooLong}
				<p id={sizeErrorId} class="text-sm text-destructive" role="alert">
					{m.chat_title_size_error({ max: WORKFLOW_RUN_NAME_MAX_BYTES })}
				</p>
			{/if}
			{#if saveError}
				<p id={saveErrorId} class="text-sm text-destructive" role="alert">{saveError}</p>
			{/if}
			{#if blocked}
				<p class="text-sm text-muted-foreground" role="alert">
					{m.workflow_run_unavailable()}
				</p>
			{/if}
		</Dialog.Header>
		<Dialog.Footer>
			<Button variant="outline" disabled={saving} onclick={onclose}
				>{m.sidebar_actions_cancel()}</Button
			>
			<Button onclick={() => void submit()} disabled={!canSave}>{m.sidebar_actions_save()}</Button>
		</Dialog.Footer>
	</Dialog.Content>
</Dialog.Root>
