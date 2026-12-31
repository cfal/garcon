<script module lang="ts">
	import type { CodeEditorController } from '$lib/files/editor/code-editor-controller.svelte.js';
	export function captureInput(input: HTMLInputElement | HTMLTextAreaElement | null) {
		if (!input) return;
		const { value, selectionStart, selectionEnd } = input;
		return (token: string) => {
			if (!input.isConnected) return;
			if (input.value === value) {
				input.setRangeText(
					token,
					selectionStart ?? value.length,
					selectionEnd ?? value.length,
					'end',
				);
				input.dispatchEvent(new Event('input', { bubbles: true }));
			}
			input.focus({ preventScroll: true });
		};
	}
	export function captureEditor(editor: CodeEditorController | null) {
		if (!editor) return;
		const source = editor.currentContent();
		const range = editor.selection;
		return (token: string) => {
			if (editor.currentContent() === source) editor.insertAtSelection(token, range);
			else editor.focus();
		};
	}
</script>

<script lang="ts">
	import Braces from '@lucide/svelte/icons/braces';
	import { buttonVariants } from '$lib/components/ui/button';
	import {
		DropdownMenu,
		DropdownMenuTrigger,
		DropdownMenuContent,
		DropdownMenuItem,
	} from '$lib/components/ui/dropdown-menu';
	import * as m from '$lib/paraglide/messages.js';

	let {
		variables,
		captureInsert,
		disabled = false,
	}: {
		variables: readonly string[];
		captureInsert: () => ((token: string) => void) | undefined;
		disabled?: boolean;
	} = $props();
	let insert: ReturnType<typeof captureInsert>;
	let token: string | undefined;
	function captureSelection(open: boolean) {
		if (!open) return;
		insert = captureInsert();
		token = undefined;
	}
	function restoreInputFocus(event: Event) {
		const apply = insert;
		insert = undefined;
		if (!apply || !token || disabled) return;
		event.preventDefault();
		apply(token);
	}
	function variableLabel(variable: string): string {
		switch (variable) {
			case 'chat_id':
				return m.template_variable_chat_id();
			case 'current_date':
				return m.template_variable_date_utc();
			case 'current_date_local':
				return m.template_variable_date_local();
			case 'arguments':
				return m.template_variable_arguments();
			case 'project_path':
				return m.template_variable_project_path();
			default:
				return `{{${variable}}}`;
		}
	}
</script>

<DropdownMenu onOpenChange={captureSelection}>
	<DropdownMenuTrigger
		class={buttonVariants({ variant: 'ghost', size: 'icon-sm' })}
		{disabled}
		title={m.template_variable_insert()}
		aria-label={m.template_variable_insert()}
	>
		<Braces class="size-4" />
	</DropdownMenuTrigger>
	<DropdownMenuContent align="end" onCloseAutoFocus={restoreInputFocus}>
		{#each variables as variable (variable)}
			<DropdownMenuItem onSelect={() => (token = `{{${variable}}}`)}>
				<span class="flex min-w-0 flex-col gap-0.5">
					<span>{variableLabel(variable)}</span>
					<code class="text-xs text-muted-foreground">{`{{${variable}}}`}</code>
				</span>
			</DropdownMenuItem>
		{/each}
	</DropdownMenuContent>
</DropdownMenu>
