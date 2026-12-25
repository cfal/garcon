<script lang="ts">
	import { resolve } from '$app/paths';
	import { getChatSessions } from '$lib/context';
	import { resolveChatReferenceTarget } from '$lib/chat/transcript/chat-reference.js';

	let { id }: { id: string } = $props();
	const sessions = getChatSessions();
	const title = $derived(resolveChatReferenceTarget(id, null, sessions.byId[id])?.title);
</script>

<a class="wrap-anywhere underline" href={resolve('/chat/[id]', { id })}>{title ?? id}</a>
