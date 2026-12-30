<script lang="ts">
	import { resolve } from '$app/paths';
	import MessageSlot from '$lib/components/shared/MessageSlot.svelte';
	import { getChatSessions } from '$lib/context';
	import { resolveChatReferenceTarget } from '$lib/chat/transcript/chat-reference.js';
	import * as m from '$lib/paraglide/messages.js';

	let { id }: { id: string } = $props();
	const sessions = getChatSessions();
	const title = $derived(resolveChatReferenceTarget(id, null, sessions.byId[id])?.title);
</script>

<MessageSlot message={(chat) => m.workflow_saved_by({ chat })}>
	<a class="wrap-anywhere underline" href={resolve('/chat/[id]', { id })}>{title ?? id}</a>
</MessageSlot>
