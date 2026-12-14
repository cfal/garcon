<script lang="ts">
	import { setWs } from '$lib/context';
	import type { WsConnection } from '$lib/ws/connection.svelte.js';
	import type { ScriptPolicyTarget } from '$lib/chat/conversation/script-policy-session.svelte.js';
	import ChatScriptPermissionsDialog from '../ChatScriptPermissionsDialog.svelte';

	let { target, onSave }: { target: ScriptPolicyTarget; onSave: () => void } = $props();
	setWs({
		isConnected: true,
		onMessageType: () => () => {},
		onConnectionChange: () => () => {},
	} as Pick<WsConnection, 'isConnected' | 'onMessageType' | 'onConnectionChange'> as WsConnection);
	let open = $state(true);
</script>

{#if open}
	<ChatScriptPermissionsDialog
		{target}
		chatTitle="Synthetic chat"
		{onSave}
		onClose={() => { open = false; }}
		getFocusReturnTarget={() => null}
	/>
{/if}
