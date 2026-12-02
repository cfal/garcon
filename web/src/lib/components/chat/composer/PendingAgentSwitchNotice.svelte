<script lang="ts">
	import ArrowRightLeft from '@lucide/svelte/icons/arrow-right-left';
	import X from '@lucide/svelte/icons/x';
	import * as m from '$lib/paraglide/messages.js';

	interface Props {
		agentLabel: string;
		disabled?: boolean;
		onCancel: () => void;
	}

	let { agentLabel, disabled = false, onCancel }: Props = $props();
	const message = $derived(m.chat_composer_pending_agent_switch({ agent: agentLabel }));
</script>

<div
	class="flex min-w-0 items-center gap-2 border-b border-border px-4 py-1.5 text-xs text-muted-foreground"
	data-pending-agent-switch
	role="status"
>
	<ArrowRightLeft class="size-3.5 shrink-0" aria-hidden="true" />
	<span class="min-w-0 flex-1 truncate" title={message}>{message}</span>
	<button
		type="button"
		class="flex size-6 shrink-0 items-center justify-center rounded text-muted-foreground hover:bg-muted hover:text-foreground focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring disabled:pointer-events-none disabled:opacity-50"
		aria-label={m.chat_composer_cancel_pending_agent_switch()}
		title={m.chat_composer_cancel_pending_agent_switch()}
		{disabled}
		onclick={onCancel}
	>
		<X class="size-3.5" aria-hidden="true" />
	</button>
</div>
