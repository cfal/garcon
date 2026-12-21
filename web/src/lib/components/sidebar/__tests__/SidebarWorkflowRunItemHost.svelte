<script lang="ts">
	import type { ChatItemLayout } from '$lib/layout/chat-item-layout.js';
	import type { SidebarVirtualWorkflowRunRow } from '$lib/sidebar/display/sidebar-virtual-chat-list';
	import type { SidebarWorkflowControls } from '$lib/sidebar/display/sidebar-workflow-controls';
	import SidebarWorkflowRunItem from '../SidebarWorkflowRunItem.svelte';

	interface SidebarWorkflowRunItemHostProps {
		row: SidebarVirtualWorkflowRunRow;
		layout?: ChatItemLayout;
		isMobile?: boolean;
		loading?: boolean;
		failed?: boolean;
		stale?: boolean;
		hasSnapshot?: boolean;
		chatTitles?: Record<string, string>;
		onToggle?: (key: string) => void;
		onOpenRun?: (runId: string) => void;
		onOpenChat?: (chatId: string) => void;
		onRetry?: () => void;
	}

	let {
		row,
		layout = 'detailed',
		isMobile = false,
		loading = false,
		failed = false,
		stale = false,
		hasSnapshot = false,
		chatTitles = {},
		onToggle = () => {},
		onOpenRun = () => {},
		onOpenChat = () => {},
		onRetry = () => {},
	}: SidebarWorkflowRunItemHostProps = $props();

	const controls: SidebarWorkflowControls = {
		get loading() {
			return loading;
		},
		get failed() {
			return failed;
		},
		get stale() {
			return stale;
		},
		ownershipPending: false,
		get hasSnapshot() {
			return hasSnapshot;
		},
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
		retry() {
			onRetry();
		},
	};
</script>

<div style="width:360px;height:76px;">
	<SidebarWorkflowRunItem {row} {controls} {layout} {isMobile} listWidth={360} />
</div>
