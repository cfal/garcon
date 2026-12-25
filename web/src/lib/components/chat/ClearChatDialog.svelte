<script lang="ts">
	import ConfirmDialog from '$lib/components/shared/ConfirmDialog.svelte';
	import * as m from '$lib/paraglide/messages.js';

	let { open, targetKind = 'all', busy, error, onCancel, onConfirm }: {
		open: boolean;
		targetKind?: 'all' | 'before-message';
		busy: boolean;
		error: string | null;
		onCancel: () => void;
		onConfirm: () => void;
	} = $props();
</script>

<ConfirmDialog
	{open}
	title={targetKind === 'before-message' ? m.chat_clear_before_title() : m.chat_clear_title()}
	description={targetKind === 'before-message' ? m.chat_clear_before_description() : m.chat_clear_description()}
	cancelLabel={m.sidebar_actions_cancel()}
	confirmLabel={busy ? m.chat_clear_pending() : m.chat_clear_confirm()}
	pending={busy}
	{error}
	{onConfirm}
	{onCancel}
/>
