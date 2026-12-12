<script lang="ts">
	import { untrack, type Snippet } from 'svelte';
	import { getWs } from '$lib/context';
	import { getChatScriptPolicy } from '$lib/api/script-permissions';
	import { subscribeScriptPolicyEvents } from '$lib/chat/conversation/script-policy-events';
	import {
		ScriptPolicySession,
		type ScriptPolicyTarget,
	} from '$lib/chat/conversation/script-policy-session.svelte.js';

	let { target, active, children, onSession }: {
		target: ScriptPolicyTarget;
		active: boolean;
		children?: Snippet<[session: ScriptPolicySession]>;
		onSession?: (session: ScriptPolicySession | null) => void;
	} = $props();

	const ws = getWs();
	let current = $state.raw<ScriptPolicySession | null>(null);
	const chatId = $derived(target.chatId);
	const view = $derived(target.transcriptViewId);
	const owner = $derived(target.agentOwnershipEpoch);

	$effect(() => {
		if (!active || !chatId || !view || !owner) return;
		const captured = { chatId, transcriptViewId: view, agentOwnershipEpoch: owner };
		const session = new ScriptPolicySession(captured, getChatScriptPolicy, () =>
			active && chatId === captured.chatId && view === captured.transcriptViewId &&
				owner === captured.agentOwnershipEpoch,
		);
		const unsubscribe = subscribeScriptPolicyEvents(
			ws,
			captured.chatId,
			() => void session.refresh(),
			(connected) => session.setConnected(connected),
		);
		untrack(() => session.setConnected(ws.isConnected));
		current = session;
		const publish = onSession;
		publish?.(session);
		return () => {
			unsubscribe();
			session.dispose();
			current = null;
			publish?.(null);
		};
	});
</script>

{#if children && active && current?.target.chatId === chatId && current.target.transcriptViewId === view &&
	current.target.agentOwnershipEpoch === owner}
	{@render children(current)}
{/if}
