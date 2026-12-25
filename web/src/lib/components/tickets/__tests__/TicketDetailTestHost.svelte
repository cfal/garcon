<script lang="ts">
	import type { ComponentProps } from 'svelte';
	import { setNotifications, setTransientLayers } from '$lib/context';
	import { setTicketChat } from '$lib/context/tickets-context';
	import { createNotificationsStore } from '$lib/stores/notifications.svelte';
	import { WorkspaceInteractionGate } from '$lib/workspace/workspace-interaction-gate.svelte';
	import { TransientLayerRegistry } from '$lib/workspace/transient-layers.svelte';
	import { AppShellStore } from '$lib/stores/app-shell.svelte';
	import { RemoteSettingsStore } from '$lib/stores/remote-settings.svelte';
	import { makeRemoteSettingsSnapshot } from '$lib/stores/__tests__/remote-settings-snapshot-fixture';
	import { TicketChatController } from '$lib/tickets/chat/ticket-chat-controller.svelte';
	import TicketDetail from '../TicketDetail.svelte';
	import TicketDiscussion from '../TicketDiscussion.svelte';
	import TicketFieldsEditor from '../TicketFieldsEditor.svelte';

	let props:
		| { kind: 'detail'; data: ComponentProps<typeof TicketDetail> }
		| { kind: 'discussion'; data: ComponentProps<typeof TicketDiscussion> }
		| { kind: 'fields'; data: ComponentProps<typeof TicketFieldsEditor> } = $props();
	const notifications = createNotificationsStore();
	const remoteSettings = new RemoteSettingsStore();
	remoteSettings.applySnapshot(makeRemoteSettingsSnapshot());
	setTicketChat(
		new TicketChatController({ appShell: new AppShellStore(), remoteSettings, notifications }),
	);
	setNotifications(notifications);
	setTransientLayers(new TransientLayerRegistry(new WorkspaceInteractionGate()));
</script>

{#if props.kind === 'detail'}
	<TicketDetail {...props.data} />
{:else if props.kind === 'discussion'}
	<TicketDiscussion {...props.data} />
{:else}
	<TicketFieldsEditor {...props.data} />
{/if}
