<script lang="ts">
	import type { BrowserDialog } from '$shared/browser';
	import * as m from '$lib/paraglide/messages.js';

	let {
		dialog,
		busy,
		onanswer,
	}: {
		dialog: BrowserDialog;
		busy: boolean;
		onanswer: (dialogId: string, accept: boolean, promptText: string | null) => void;
	} = $props();

	const uid = $props.id();
	let promptText = $state<string | null>(null);
	const title = $derived(
		dialog.kind === 'beforeunload'
			? m.browser_dialog_beforeunload()
			: dialog.kind === 'confirm'
				? m.browser_dialog_confirm()
				: dialog.kind === 'prompt'
					? m.browser_dialog_prompt()
					: m.browser_dialog_alert(),
	);
	const BUTTON_CLASS =
		'inline-flex h-8 items-center rounded-md border border-status-warning-border px-3 text-xs font-medium hover:bg-accent hover:text-foreground focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring disabled:pointer-events-none disabled:opacity-50';
</script>

<form
	class="flex shrink-0 flex-wrap items-center gap-2 border-b border-status-warning-border bg-status-warning px-3 py-2 text-sm text-status-warning-foreground"
	aria-labelledby="{uid}-title"
	aria-describedby="{uid}-message"
	aria-live="polite"
	onsubmit={(event) => {
		event.preventDefault();
		if (busy) return;
		onanswer(dialog.dialogId, true, dialog.kind === 'prompt' ? promptText : null);
	}}
>
	<div class="min-w-0 flex-1">
		<p id="{uid}-title" class="text-xs font-medium">{title}</p>
		<p id="{uid}-message" class="max-h-24 overflow-y-auto break-words whitespace-pre-wrap">
			{dialog.message}
		</p>
	</div>
	{#if dialog.kind === 'prompt'}
		<input
			type="text"
			class="h-8 min-w-40 flex-1 rounded-md border border-border bg-background px-2 text-base text-foreground focus-visible:border-ring focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring/50 md:pointer-fine:text-xs"
			aria-label={m.browser_dialog_prompt_label()}
			value={promptText ?? dialog.defaultPrompt ?? ''}
			oninput={(event) => (promptText = event.currentTarget.value)}
			disabled={busy}
		/>
	{/if}
	<div class="flex shrink-0 items-center gap-2">
		{#if dialog.kind !== 'alert'}
			<button
				type="button"
				class={BUTTON_CLASS}
				disabled={busy}
				onclick={() => onanswer(dialog.dialogId, false, null)}
			>
				{dialog.kind === 'beforeunload' ? m.browser_dialog_stay() : m.browser_dialog_dismiss()}
			</button>
		{/if}
		<button type="submit" class={BUTTON_CLASS} disabled={busy}>
			{dialog.kind === 'beforeunload'
				? m.browser_dialog_leave()
				: dialog.kind === 'alert'
					? m.browser_dialog_ok()
					: m.browser_dialog_accept()}
		</button>
	</div>
</form>
