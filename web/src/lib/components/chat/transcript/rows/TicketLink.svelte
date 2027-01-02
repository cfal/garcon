<script lang="ts">
	import { appPath } from '$lib/deployment/paths';
	import { ticketHref } from '$lib/tickets/catalog/ticket-deep-link.js';
	import * as m from '$lib/paraglide/messages.js';

	let { id, class: className, onOpen }: {
		id: string;
		class: string;
		onOpen: (id: string) => Promise<void>;
	} = $props();
	let error = $state<string | null>(null);

	function open(event: MouseEvent): void {
		if (event.button !== 0 || event.metaKey || event.ctrlKey || event.shiftKey || event.altKey) return;
		event.preventDefault();
		event.stopPropagation();
		error = null;
		void onOpen(id).catch((cause: unknown) => {
			error = cause instanceof Error ? cause.message : m.workspace_open_failed();
		});
	}
</script>

<a
	href={appPath(ticketHref(id))}
	class={className}
	data-ticket-reference-id={id}
	onclick={open}
	onpointerdowncapture={(event) => event.stopPropagation()}
	oncontextmenu={(event) => event.stopPropagation()}>{id}</a
>{#if error}<span role="alert" class="text-status-error-foreground"> {error}</span>{/if}
