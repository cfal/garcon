<script lang="ts">
	import type { CodeEditorController } from '$lib/files/editor/code-editor-controller.svelte.js';
	import FileVimLoadError from './FileVimLoadError.svelte';
	import * as m from '$lib/paraglide/messages.js';
	let {
		editor,
		allowReload = false,
	}: { allowReload?: boolean; editor: CodeEditorController | null } = $props();
</script>

{#if editor?.vim.error}
	{#if allowReload}
		<FileVimLoadError />
	{:else}
		<p
			role="alert"
			class="shrink-0 border-b border-status-error-border bg-status-error px-3 py-2 text-xs text-status-error-foreground"
		>
			{m.editor_vim_load_failed()}
		</p>
	{/if}
{/if}
{#if editor?.vim.clipboardFailed}
	<div
		role="alert"
		class="shrink-0 border-b border-status-error-border bg-status-error px-3 py-2 text-xs text-status-error-foreground"
	>
		{m.editor_vim_copy_failed()}
	</div>
{/if}
