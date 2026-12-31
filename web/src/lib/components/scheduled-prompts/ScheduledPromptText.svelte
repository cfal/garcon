<script lang="ts">
	import { onDestroy, tick, untrack } from 'svelte';
	import { getAppShell, getPreambles, getSnippets } from '$lib/context';
	import ComposerSnippetPalette from '$lib/components/chat/composer/ComposerSnippetPalette.svelte';
	import TemplateVariableMenu from '$lib/components/prompt-editor/TemplateVariableMenu.svelte';
	import { ScheduledPromptSnippets } from '$lib/components/settings/scheduled-prompt-snippets.svelte';
	import { contentSizedTextarea } from '$lib/components/ui/textarea/content-sized-textarea.svelte.js';
	import { RUNTIME_TEMPLATE_VARIABLES } from '$shared/template-tokens';
	import type { ScheduledSnippetExpansionContext } from '$shared/snippets';
	import Scissors from '@lucide/svelte/icons/scissors';
	import * as m from '$lib/paraglide/messages.js';

	import type { ScheduledPromptFormState } from '../settings/scheduled-prompt-form-state.svelte';
	let {
		form,
		ref = $bindable(null),
		snippetContext,
		snippetContextKey,
		snippetTrigger,
		onKeydown,
	}: {
		form: Pick<
			ScheduledPromptFormState,
			'prompt' | 'promptError' | 'targetType' | 'promptTransformPending'
		>;
		ref?: HTMLTextAreaElement | null;
		snippetContext: ScheduledSnippetExpansionContext | null;
		snippetContextKey: string;
		snippetTrigger: string;
		onKeydown: (event: KeyboardEvent) => void;
	} = $props();

	const value = $derived(form.prompt);
	const onChange = (text: string) => {
		form.prompt = text;
	};
	const appShell = getAppShell();
	const snippetCatalog = getSnippets();
	const preambleCatalog = getPreambles();
	const helpId = $props.id();
	const contentSizing = contentSizedTextarea(() => value);
	const interactionKey = $derived(`${JSON.stringify(snippetContext)}\u0000${snippetContextKey}`);
	const snippets = new ScheduledPromptSnippets({
		snippets: snippetCatalog,
		preambles: preambleCatalog,
		get prompt() {
			return value;
		},
		get context() {
			return snippetContext;
		},
		get interactionKey() {
			return interactionKey;
		},
		onInsert: async (text, caret) => {
			onChange(text);
			await tick();
			ref?.focus({ preventScroll: true });
			ref?.setSelectionRange(caret, caret);
		},
		onPendingChange: (pending) => (form.promptTransformPending = pending),
		onSourceChanged: (source) =>
			void (source === 'snippet' ? snippetCatalog : preambleCatalog).refreshIfLoaded(),
	});
	$effect(() => {
		interactionKey;
		untrack(() => snippets.cancel());
	});
	onDestroy(() => snippets.cancel());
	const returnFocus = () => ref?.focus({ preventScroll: true });

	function handleInput(event: Event & { currentTarget: HTMLTextAreaElement }): void {
		onChange(event.currentTarget.value);
		if ((event as unknown as InputEvent).isComposing) return;
		snippets.detectTrigger(
			event.currentTarget.selectionStart,
			snippetTrigger,
			event.currentTarget.value,
		);
	}
</script>

<section class="flex min-h-0 flex-col">
	<div
		class="order-last flex min-h-11 shrink-0 items-center justify-between gap-2 border-t ps-4 pe-2 sm:ps-5 sm:pe-4"
	>
		<label for="scheduled-prompt-text" class="sr-only">{m.scheduled_prompts_prompt()}</label>
		<div class="flex items-center gap-1 text-xs text-muted-foreground">
			{#if snippets.expansion.pending}<span role="status">{m.snippets_expanding()}</span>{/if}
			<button
				class="flex h-8 items-center gap-1.5 rounded px-2 hover:bg-muted hover:text-foreground disabled:opacity-50"
				disabled={snippets.expansion.pending}
				onclick={() =>
					snippets.open(ref?.selectionStart ?? value.length, ref?.selectionEnd ?? value.length)}
				><Scissors class="size-4" />{m.scheduled_prompts_insert_snippet()}</button
			>
			<TemplateVariableMenu
				variables={RUNTIME_TEMPLATE_VARIABLES}
				getInput={() => ref}
				onInsert={onChange}
				disabled={snippets.expansion.pending}
			/>
		</div>
		<span class="text-end text-xs text-muted-foreground">{m.scheduled_prompts_runtime_note()}</span>
	</div>
	<textarea
		{@attach contentSizing}
		bind:this={ref}
		id="scheduled-prompt-text"
		{value}
		readonly={snippets.expansion.pending}
		oninput={handleInput}
		onkeydown={onKeydown}
		aria-describedby={helpId}
		aria-invalid={form.prompt.trim() && form.promptError ? 'true' : undefined}
		placeholder={m.scheduled_prompts_prompt_placeholder()}
		class="block min-h-0 flex-1 w-full resize-none bg-transparent px-4 py-4 text-base leading-6 outline-none placeholder:text-muted-foreground sm:px-5 sm:pointer-fine:text-sm sm:pointer-fine:leading-6"
	></textarea>
	<p id={helpId} class="sr-only">
		{m.scheduled_prompts_prompt_description()}
		{form.targetType === 'new-chat'
			? m.scheduled_prompts_new_chat_id_help({ token: '{{chat_id}}' })
			: m.scheduled_prompts_existing_chat_id_help({ token: '{{chat_id}}' })}
	</p>
	{#if snippets.error}<p role="alert" class="px-5 pb-3 text-xs text-destructive">
			{snippets.error}
		</p>{/if}
</section>

<ComposerSnippetPalette
	open={snippets.palette.isOpen}
	triggerPrefix={snippetTrigger}
	onOpenChange={(open) => (open ? snippets.palette.openFromMenu() : snippets.palette.hide())}
	initialQuery={snippets.palette.initialQuery}
	{interactionKey}
	insertionError={snippets.error}
	contextHint={snippetContext ? null : m.snippets_palette_context_hint()}
	onInsert={(snippet, argumentsText) => snippets.insert(snippet, argumentsText)}
	onCancelled={() => snippets.palette.dismiss()}
	onReturnFocus={returnFocus}
	onEditSnippets={() => appShell.openSnippetsOverScheduledPrompts(returnFocus)}
/>
