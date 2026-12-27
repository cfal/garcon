<script lang="ts">
	import { onMount } from 'svelte';
	import { Input } from '$lib/components/ui/input';
	import { Textarea } from '$lib/components/ui/textarea';
	import * as m from '$lib/paraglide/messages.js';
	import type { PreambleStorageDraft } from './preamble-storage-state.svelte.js';

	interface Props {
		draft: PreambleStorageDraft;
		keyError: string | null;
		disabled: boolean;
		onSubmit: () => void;
	}

	let { draft, keyError, disabled, onSubmit }: Props = $props();
	const uid = $props.id();
	let keyInput = $state<HTMLInputElement | null>(null);
	let valueInput = $state<HTMLTextAreaElement | null>(null);

	onMount(() => (draft.original ? valueInput : keyInput)?.focus());

	function reveal(element: HTMLElement): void {
		element.scrollIntoView({ block: 'nearest' });
	}

	function submitWithKeyboard(event: KeyboardEvent): void {
		if (event.key !== 'Enter' || (!event.ctrlKey && !event.metaKey)) return;
		event.preventDefault();
		onSubmit();
	}
</script>

<div class="space-y-4">
	<div class="space-y-1.5">
		<label for="{uid}-key" class="text-sm font-medium text-foreground">
			{m.preamble_storage_key_label()}
		</label>
		<Input
			id="{uid}-key"
			bind:ref={keyInput}
			bind:value={draft.key}
			autocomplete="off"
			autocapitalize="off"
			spellcheck={false}
			class="font-mono"
			readonly={draft.original !== null || draft.conflict !== null}
			{disabled}
			aria-invalid={Boolean(keyError)}
			aria-describedby="{uid}-key-error"
		/>
		<p id="{uid}-key-error" class="min-h-4 text-xs text-destructive">{keyError ?? ''}</p>
	</div>

	{#if !draft.original}
		<fieldset class="flex gap-4 text-sm" {disabled}>
			<legend class="mb-1.5 font-medium text-foreground">{m.preamble_storage_type_label()}</legend>
			<label>
				<input type="radio" name="{uid}-type" value="text" bind:group={draft.type} />
				{m.preamble_storage_type_text()}
			</label>
			<label>
				<input type="radio" name="{uid}-type" value="json" bind:group={draft.type} />
				{m.preamble_storage_type_json()}
			</label>
		</fieldset>
	{/if}

	{#if draft.conflict}
		{@const current = draft.conflict.current}
		<div
			{@attach reveal}
			data-slot="preamble-storage-conflict"
			class="space-y-1.5 rounded-md border border-destructive/50 p-3"
		>
			<p role="alert" class="text-sm text-destructive">
				{current ? m.preamble_storage_conflict_changed() : m.preamble_storage_conflict_deleted()}
			</p>
			{#if current}
				<label for="{uid}-current" class="text-sm font-medium text-foreground">
					{m.preamble_storage_current_value()}
					{#if current.type !== draft.type}
						({current.type === 'json' ? m.preamble_storage_type_json() : m.preamble_storage_type_text()})
					{/if}
				</label>
				<Textarea id="{uid}-current" value={current.text} readonly class="max-h-32 font-mono" />
			{/if}
		</div>
	{/if}
	{#if draft.error}
		<p {@attach reveal} role="alert" class="rounded-md bg-destructive/10 px-3 py-2 text-sm text-destructive">
			{draft.error}
		</p>
	{/if}

	<div class="space-y-1.5">
		<label for="{uid}-value" class="text-sm font-medium text-foreground">
			{draft.conflict ? m.preamble_storage_your_value() : m.preamble_storage_value_label()}
		</label>
		<Textarea
			id="{uid}-value"
			bind:ref={valueInput}
			bind:value={draft.text}
			onkeydown={submitWithKeyboard}
			rows={6}
			spellcheck={draft.type === 'text'}
			class="font-mono"
			readonly={disabled}
			aria-invalid={Boolean(draft.error)}
			aria-describedby={draft.type === 'json' ? `${uid}-value-help` : undefined}
		/>
		{#if draft.type === 'json'}
			<p id="{uid}-value-help" class="text-xs text-muted-foreground">
				{m.preamble_storage_json_help()}
			</p>
		{/if}
	</div>
</div>
