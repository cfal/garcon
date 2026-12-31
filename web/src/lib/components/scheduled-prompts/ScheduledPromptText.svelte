<script lang="ts">
	import { onDestroy, onMount, untrack } from 'svelte';
	import {
		getAppShell,
		getLocalSettings,
		getPreambles,
		getSnippets,
		getThemeRuntime,
	} from '$lib/context';
	import ComposerSnippetPalette from '$lib/components/chat/composer/ComposerSnippetPalette.svelte';
	import EditorSettingsMenu from '$lib/components/files/EditorSettingsMenu.svelte';
	import TemplateVariableMenu, {
		captureEditor,
	} from '$lib/components/prompt-editor/TemplateVariableMenu.svelte';
	import WorkflowSourceEditor from '$lib/components/workflows/WorkflowSourceEditor.svelte';
	import { ScheduledPromptSnippets } from '$lib/components/settings/scheduled-prompt-snippets.svelte';
	import {
		sourceEditorSettings,
		WorkflowSourceView,
	} from '$lib/workflows/source/workflow-source-view.svelte.js';
	import { CompositeRendererProvider } from '$lib/workspace/composite-renderer-provider.js';
	import { rendererThemeIdFor } from '$lib/theme/themes.js';
	import { RUNTIME_TEMPLATE_VARIABLES } from '$shared/template-tokens';
	import type { ScheduledSnippetExpansionContext } from '$shared/snippets';
	import Scissors from '@lucide/svelte/icons/scissors';
	import * as m from '$lib/paraglide/messages.js';

	import type { ScheduledPromptFormState } from '../settings/scheduled-prompt-form-state.svelte';
	let {
		form,
		autofocus,
		snippetContext,
		snippetContextKey,
		snippetTrigger,
		onSave,
	}: {
		form: Pick<
			ScheduledPromptFormState,
			'buffer' | 'prompt' | 'promptError' | 'targetType' | 'promptTransformPending'
		>;
		autofocus: boolean;
		snippetContext: ScheduledSnippetExpansionContext | null;
		snippetContextKey: string;
		snippetTrigger: string;
		onSave: () => void;
	} = $props();

	const appShell = getAppShell();
	const settings = getLocalSettings();
	const theme = getThemeRuntime();
	const snippetCatalog = getSnippets();
	const preambleCatalog = getPreambles();
	const helpId = $props.id();
	const interactionKey = $derived(`${JSON.stringify(snippetContext)}\u0000${snippetContextKey}`);
	const snippets = new ScheduledPromptSnippets({
		snippets: snippetCatalog,
		preambles: preambleCatalog,
		get prompt() {
			return form.prompt;
		},
		get context() {
			return snippetContext;
		},
		get interactionKey() {
			return interactionKey;
		},
		onInsert: (text, range) =>
			view.editor?.insertAtSelection(text, { from: range.start, to: range.end }) ?? false,
		onPendingChange: (pending) => {
			form.promptTransformPending = pending;
			form.buffer.readOnly = pending;
			view.editor?.reconfigure();
		},
		onSourceChanged: (source) =>
			void (source === 'snippet' ? snippetCatalog : preambleCatalog).refreshIfLoaded(),
	});
	const host = new CompositeRendererProvider();
	const view = new WorkflowSourceView(
		untrack(() => form.buffer),
		{
			loadEditorRuntime: () => import('$lib/workflows/source/workflow-editor-runtime.js'),
			editorSettings: () => ({
				...sourceEditorSettings(settings, true),
				editorThemeId: rendererThemeIdFor(theme.profile),
			}),
			onSave: () => onSave(),
			text: {
				placeholder: m.scheduled_prompts_prompt_placeholder(),
				onInput: (doc, caret) => {
					if (snippetTrigger) snippets.detectTrigger(caret, snippetTrigger, doc.toString());
				},
			},
		},
	);
	let textbox = $state<HTMLElement | null>(null);
	let initialFocus: Element | null;
	onMount(() => {
		initialFocus = document.activeElement;
		void host.attach();
		return () => host.detach();
	});
	$effect(() => {
		if (!textbox) return;
		if (
			autofocus &&
			!textbox.closest('[hidden]') &&
			(document.activeElement === initialFocus || document.activeElement === document.body)
		)
			view.editor?.focus();
		initialFocus = null;
	});
	$effect(() => {
		textbox?.setAttribute('aria-invalid', String(Boolean(form.prompt.trim() && form.promptError)));
	});
	$effect(() => {
		interactionKey;
		untrack(() => snippets.cancel());
	});
	onDestroy(() => {
		snippets.cancel();
		view.dispose();
	});
	const returnFocus = () => view.editor?.focus();
</script>

<section class="flex min-h-0 min-w-0 flex-col">
	<div
		class="order-last flex min-h-11 shrink-0 items-center justify-between gap-2 border-t ps-4 pe-2 sm:ps-5"
		data-prompt-tools
	>
		<div class="flex shrink-0 items-center gap-1 text-xs text-muted-foreground">
			{#if snippets.expansion.pending}<span role="status">{m.snippets_expanding()}</span>{/if}
			<button
				class="flex h-8 items-center gap-1.5 rounded px-2 hover:bg-muted hover:text-foreground disabled:opacity-50"
				disabled={!textbox || snippets.expansion.pending}
				onclick={() => {
					const { from, to } = view.editor?.selection ?? { from: 0, to: 0 };
					snippets.open(from, to);
				}}><Scissors class="size-4" />{m.scheduled_prompts_insert_snippet()}</button
			>
			<TemplateVariableMenu
				variables={RUNTIME_TEMPLATE_VARIABLES}
				captureInsert={() => captureEditor(view.editor)}
				disabled={!textbox || snippets.expansion.pending}
			/>
		</div>
		<span class="hidden sm:block ms-auto text-end text-xs text-muted-foreground"
			>{m.scheduled_prompts_runtime_note()}</span
		>
		<EditorSettingsMenu text />
	</div>
	<div class="min-h-0 flex-1">
		<WorkflowSourceEditor
			{view}
			{host}
			primary
			id="scheduled-prompt-text"
			label={m.scheduled_prompts_prompt()}
			describedBy={helpId}
			bind:textbox
		/>
	</div>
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
