<script lang="ts">
	import { untrack } from 'svelte';
	import { getWs } from '$lib/context';
	import { getChatScriptPolicy } from '$lib/api/script-permissions';
	import { subscribeScriptPolicyEvents } from '$lib/chat/conversation/script-policy-events';
	import {
		ScriptPolicySession,
		type ScriptPolicyTarget,
	} from '$lib/chat/conversation/script-policy-session.svelte.js';

	let { target, active, onSession }: {
		target: ScriptPolicyTarget;
		active: boolean;
		onSession: (session: ScriptPolicySession | null) => void;
	} = $props();

	const ws = getWs();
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
		const publish = onSession;
		publish(session);
		return () => {
			unsubscribe();
			session.dispose();
			publish(null);
		};
	});
</script>
