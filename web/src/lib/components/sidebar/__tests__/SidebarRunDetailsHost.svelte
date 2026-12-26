<script lang="ts">
	import { untrack } from 'svelte';
	import { setNotifications } from '$lib/context';
	import { setExecutorsTestContext } from '$lib/executors/__tests__/executors-test-context';
	import { localExecutor } from '$lib/executors/__tests__/fixtures';
	import type { ExecutorSnapshot } from '$shared/executors';
	import { NotificationsStore } from '$lib/stores/notifications.svelte';
	import { setRunConfirmation, type Confirmation } from '../sidebar-run-confirmation';
	import SidebarRunMenu from '../SidebarRunMenu.svelte';
	import SidebarRunDialog from '../SidebarRunDialog.svelte';
	import type { SidebarVirtualWorkflowRunRow } from '$lib/sidebar/display/sidebar-virtual-chat-list';
	import type { SidebarWorkflowControls } from '$lib/sidebar/display/sidebar-workflow-controls';

	let {
		row,
		controls,
		isMobile = false,
		executors = [localExecutor],
		onMoveUp = () => {},
		onMoveDown = () => {},
		onRequest,
	}: {
		row: SidebarVirtualWorkflowRunRow;
		controls: SidebarWorkflowControls;
		isMobile?: boolean;
		executors?: readonly ExecutorSnapshot[];
		onMoveUp?: () => void;
		onMoveDown?: () => void;
		onRequest?: (request: Confirmation) => void;
	} = $props();
	untrack(() => setExecutorsTestContext(executors));
	setNotifications(new NotificationsStore());

	let pending = $state.raw<Confirmation | null>(null);
	let itemEl = $state<HTMLDivElement | null>(null);
	setRunConfirmation((request) => {
		onRequest?.(request);
		if (!pending) pending = request;
	});
</script>

<div
	class="group relative flex h-full items-center"
	style="width:360px;height:76px;"
	bind:this={itemEl}
>
	<SidebarRunMenu
		{row}
		{isMobile}
		hasAdditionalLines={false}
		{controls}
		{itemEl}
		{onMoveUp}
		{onMoveDown}
	/>
</div>

{#if pending}
	<SidebarRunDialog request={pending} {controls} onclose={() => (pending = null)} />
{/if}
