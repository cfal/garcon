<script lang="ts">
	import { setNotifications } from '$lib/context';
	import { NotificationsStore } from '$lib/stores/notifications.svelte';
	import type { WorkflowSidebarRun } from '$shared/workflow-types';
	import type { SidebarWorkflowControls } from '$lib/sidebar/display/sidebar-workflow-controls';
	import type { Confirmation } from '../sidebar-run-confirmation';
	import SidebarRunDialog from '../SidebarRunDialog.svelte';

	let {
		run,
		request,
		show = true,
		refresh,
		onclosed,
	}: {
		run: WorkflowSidebarRun | null;
		request: Confirmation;
		show?: boolean;
		refresh: () => void;
		onclosed?: () => void;
	} = $props();
	setNotifications(new NotificationsStore());
	const controls: SidebarWorkflowControls = {
		get runs() {
			return run ? [run] : [];
		},
		runsAvailable: true,
		toggle: () => {},
		openRun: () => {},
		openChat: () => {},
		chatTitle: () => '',
		refresh: () => refresh(),
	};
</script>

{#if show}
	<SidebarRunDialog {request} {controls} onclose={() => onclosed?.()} />
{/if}
