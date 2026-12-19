<script lang="ts">
	import type { ChatItemLayout } from '$lib/layout/chat-item-layout.js';
	import type {
		SidebarVirtualWorkflowRow,
		SidebarWorkflowFilter,
	} from '$lib/sidebar/display/sidebar-virtual-chat-list';
	import type { SidebarWorkflowControls } from '$lib/sidebar/display/sidebar-workflow-controls';
	import SidebarWorkflowRunItem from '../SidebarWorkflowRunItem.svelte';

	interface SidebarWorkflowRunItemHostProps {
		row: SidebarVirtualWorkflowRow;
		layout?: ChatItemLayout;
		isMobile?: boolean;
		filter?: SidebarWorkflowFilter;
		loading?: boolean;
		failed?: boolean;
		stale?: boolean;
		hasSnapshot?: boolean;
		hasMoreTerminal?: boolean;
		chatTitles?: Record<string, string>;
		onSetFilter?: (filter: SidebarWorkflowFilter) => void;
		onToggle?: (key: string) => void;
		onOpenRun?: (runId: string) => void;
		onOpenChat?: (chatId: string) => void;
		onOpenLibrary?: () => void;
		onRetry?: () => void;
	}

	let {
		row,
		layout = 'detailed',
		isMobile = false,
		filter = 'all',
		loading = false,
		failed = false,
		stale = false,
		hasSnapshot = false,
		hasMoreTerminal = false,
		chatTitles = {},
		onSetFilter = () => {},
		onToggle = () => {},
		onOpenRun = () => {},
		onOpenChat = () => {},
		onOpenLibrary = () => {},
		onRetry = () => {},
	}: SidebarWorkflowRunItemHostProps = $props();

	const controls: SidebarWorkflowControls = {
		get filter() {
			return filter;
		},
		get loading() {
			return loading;
		},
		get failed() {
			return failed;
		},
		get stale() {
			return stale;
		},
		get hasSnapshot() {
			return hasSnapshot;
		},
		get hasMoreTerminal() {
			return hasMoreTerminal;
		},
		setFilter(value) {
			onSetFilter(value);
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
		openLibrary() {
			onOpenLibrary();
		},
		retry() {
			onRetry();
		},
	};
</script>

<div style="width:360px;height:76px;">
	<SidebarWorkflowRunItem {row} {controls} {layout} {isMobile} />
</div>
