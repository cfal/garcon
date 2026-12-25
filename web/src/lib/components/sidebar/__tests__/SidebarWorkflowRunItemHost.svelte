<script lang="ts">
	import type { ChatItemLayout } from '$lib/layout/chat-item-layout.js';
	import type { SidebarVirtualWorkflowRunRow } from '$lib/sidebar/display/sidebar-virtual-chat-list';
	import type { SidebarWorkflowControls } from '$lib/sidebar/display/sidebar-workflow-controls';
	import SidebarWorkflowRunItem from '../SidebarWorkflowRunItem.svelte';

	interface SidebarWorkflowRunItemHostProps {
		row: SidebarVirtualWorkflowRunRow;
		layout?: ChatItemLayout;
		isMobile?: boolean;
		chatTitles?: Record<string, string>;
		currentTime?: Date;
		onToggle?: (key: string) => void;
		onOpenRun?: (runId: string) => void;
		onOpenChat?: (chatId: string) => void;
	}

	let {
		row,
		layout = 'detailed',
		isMobile = false,
		chatTitles = {},
		currentTime,
		onToggle = () => {},
		onOpenRun = () => {},
		onOpenChat = () => {},
	}: SidebarWorkflowRunItemHostProps = $props();

	const controls: SidebarWorkflowControls = {
		runs: [],
		runsAvailable: true,
		toggle(key) {
			onToggle(key);
		},
		openRun(runId) {
			onOpenRun(runId);
		},
		openChat(chatId) {
			onOpenChat(chatId);
		},
		chatTitle(chatId) {
			return chatTitles[chatId] ?? '';
		},
		refresh() {},
	};
</script>

<div style="width:360px;height:76px;">
	<SidebarWorkflowRunItem {row} {controls} {layout} {isMobile} {currentTime} listWidth={360} />
</div>
