<script lang="ts">
	import { untrack } from 'svelte';
	import { setAppShell, setChatSessions, setWs } from '$lib/context';
	import type { WsConnection } from '$lib/ws/connection.svelte.js';
	import type { ScriptPolicyTarget } from '$lib/chat/conversation/script-policy-session.svelte.js';
	import { ChatSessionsStore } from '$lib/chat/sessions/chat-sessions.svelte';
	import { createAppShellStore, type AppShellStore } from '$lib/stores/app-shell.svelte';
	import ChatScriptPermissionsDialog from '../ChatScriptPermissionsDialog.svelte';

	let { target, onSave, executorId, appShell = createAppShellStore(), wsControl }: {
		target: ScriptPolicyTarget;
		onSave: () => void;
		executorId?: string;
		appShell?: AppShellStore;
		wsControl?: { invalidate?: () => void };
	} = $props();
	setWs({
		isConnected: true,
		onMessageType: (type: string, listener: (message: unknown) => void) => {
			if (type === 'chat-script-permissions-invalidated' && wsControl) {
				wsControl.invalidate = () => {
					listener({ type, chatId: target.chatId });
				};
			}
			return () => {};
		},
		onConnectionChange: () => () => {},
	} as Pick<WsConnection, 'isConnected' | 'onMessageType' | 'onConnectionChange'> as WsConnection);
	setChatSessions(new ChatSessionsStore());
	setAppShell(untrack(() => appShell));
	let open = $state(true);
</script>

{#if open}
	<ChatScriptPermissionsDialog
		{target}
		chatTitle="Synthetic chat"
		{executorId}
		{onSave}
		onClose={() => { open = false; }}
		getFocusReturnTarget={() => null}
	/>
{/if}
