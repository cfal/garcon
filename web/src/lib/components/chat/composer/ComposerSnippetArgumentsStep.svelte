<script lang="ts">
	import { Button } from '$lib/components/ui/button';
	import { contentSizedTextarea } from '$lib/components/ui/textarea/content-sized-textarea.svelte.js';
	import * as m from '$lib/paraglide/messages.js';
	import { SNIPPET_ARGUMENTS_MAX_LENGTH } from '$shared/snippets';

	interface Props {
		value: string;
		preview: string;
		insertionError?: string | null;
		submitting?: boolean;
		onSubmit: (value: string) => void;
	}

	let {
		value = $bindable(''),
		preview,
		insertionError = null,
		submitting = false,
		onSubmit,
	}: Props = $props();
	const uid = $props.id();
	const inputId = `${uid}-arguments`;
	let inputRef = $state<HTMLTextAreaElement | null>(null);
	const contentSizing = contentSizedTextarea(() => value);
	const tooLong = $derived(value.length > SNIPPET_ARGUMENTS_MAX_LENGTH);
	const visibleError = $derived(tooLong ? m.prompts_arguments_too_long() : insertionError);

	$effect(() => {
		if (!inputRef) return;
		inputRef.focus({ preventScroll: true });
		inputRef.select();
	});

	function submit(): void {
		if (tooLong || submitting) return;
		onSubmit(value);
	}

	function handleKeyDown(event: KeyboardEvent): void {
		if (event.isComposing || event.keyCode === 229) return;
		if (event.key !== 'Enter' || event.shiftKey) return;
		event.preventDefault();
		submit();
	}
</script>

<form
	class="flex min-h-0 flex-1 flex-col"
	onsubmit={(event) => {
		event.preventDefault();
		submit();
	}}
>
	<div class="grid min-h-0 flex-1 content-start gap-3 overflow-y-auto px-5 py-5">
		<label for={inputId} class="text-sm font-medium text-foreground">
			{m.prompts_arguments_label()}
		</label>
		<textarea
			{@attach contentSizing}
			bind:this={inputRef}
			id={inputId}
			bind:value
			onkeydown={handleKeyDown}
			rows="1"
			readonly={submitting}
			aria-invalid={tooLong}
			aria-describedby="{inputId}-error"
			autocapitalize="off"
			class="content-sized-textarea max-h-36 w-full overflow-y-auto rounded-md border border-input bg-background px-3 py-2 text-base leading-5 outline-none focus-visible:ring-2 focus-visible:ring-ring sm:pointer-fine:text-sm"
		></textarea>
		<div
			data-slot="composer-arguments-preview"
			class="max-h-48 overflow-y-auto rounded-md border border-border bg-muted/30 px-3 py-2 text-xs leading-5 whitespace-pre-wrap text-muted-foreground"
		>
			{preview}
		</div>
		<p
			id="{inputId}-error"
			role={visibleError ? 'alert' : undefined}
			class="min-h-4 text-xs text-destructive"
		>
			{visibleError ?? ''}
		</p>
	</div>

	<div class="flex shrink-0 items-center justify-end gap-2 border-t border-border px-5 py-3">
		<Button type="submit" disabled={tooLong || submitting}>
			{m.prompts_add_button()}
		</Button>
	</div>
</form>
