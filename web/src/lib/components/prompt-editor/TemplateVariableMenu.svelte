<script lang="ts">
	import type { CodeEditorController } from '$lib/files/editor/code-editor-controller.svelte.js';
	import { RUNTIME_TEMPLATE_VARIABLES } from '$shared/template-tokens';
	import Braces from '@lucide/svelte/icons/braces';
	import { buttonVariants } from '$lib/components/ui/button';
	import {
		DropdownMenu,
		DropdownMenuTrigger,
		DropdownMenuContent,
		DropdownMenuItem,
	} from '$lib/components/ui/dropdown-menu';
	import * as m from '$lib/paraglide/messages.js';

	type Target = HTMLInputElement | HTMLTextAreaElement | CodeEditorController | null;

	let {
		target,
		variables = RUNTIME_TEMPLATE_VARIABLES,
		disabled = false,
	}: {
		target: Target;
		variables?: readonly string[];
		disabled?: boolean;
	} = $props();

	function captureInsert(field: Target) {
		if (!field) return;
		if ('insertAtSelection' in field) {
			const source = field.currentContent();
			const range = field.selection;
			return (token: string) => {
				if (field.currentContent() === source) field.insertAtSelection(token, range);
				else field.focus();
			};
		}
		const { value, selectionStart, selectionEnd } = field;
		const start = selectionStart ?? value.length;
		const end = selectionEnd ?? value.length;
		return (token: string) => {
			if (!field.isConnected) return;
			if (field.value === value) {
				field.setRangeText(token, start, end, 'end');
				field.dispatchEvent(new Event('input', { bubbles: true }));
			}
			field.focus({ preventScroll: true });
		};
	}

	let insert: ReturnType<typeof captureInsert>;
	let token: string | undefined;
	function captureSelection(open: boolean) {
		if (!open) return;
		insert = captureInsert(target);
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
