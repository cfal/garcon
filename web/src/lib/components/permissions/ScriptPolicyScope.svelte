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
		if (!active || !chatId || view === '' || !owner) return;
		const captured = { chatId, transcriptViewId: view, agentOwnershipEpoch: owner };
		const session = new ScriptPolicySession(captured, getChatScriptPolicy, () =>
			active && chatId === captured.chatId && view === captured.transcriptViewId &&
				owner === captured.agentOwnershipEpoch,
		);
		const handleConnection = (connected: boolean) =>
			session.setConnected(connected && document.visibilityState !== 'hidden');
		const handleVisibility = () => handleConnection(ws.isConnected);
		const unsubscribe = subscribeScriptPolicyEvents(
			ws,
			captured.chatId,
			() => void session.refresh(),
			handleConnection,
		);
		document.addEventListener('visibilitychange', handleVisibility);
		untrack(handleVisibility);
		const publish = onSession;
		publish(session);
		return () => {
			unsubscribe();
			document.removeEventListener('visibilitychange', handleVisibility);
			session.dispose();
			publish(null);
		};
	});
</script>
