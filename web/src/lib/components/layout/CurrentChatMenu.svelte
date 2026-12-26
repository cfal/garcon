<script lang="ts">
	import EllipsisVertical from '@lucide/svelte/icons/ellipsis-vertical';
	import {
		DropdownMenu,
		DropdownMenuContent,
		DropdownMenuTrigger,
	} from '$lib/components/ui/dropdown-menu';
	import {
		FLOATING_ICON_TRIGGER_CLASS,
		FLOATING_TOOLBAR_RAIL_CLASS,
	} from '$lib/components/shared/floating-toolbar-styles.js';
	import { cn } from '$lib/utils/cn';
	import type { ChatSessionRecord } from '$lib/chat/sessions/chat-session-types';
	import CurrentChatMenuItems from './CurrentChatMenuItems.svelte';
	import * as m from '$lib/paraglide/messages.js';

	interface CurrentChatMenuProps {
		selectedChat: ChatSessionRecord | null;
		isMobileLayout: boolean;
		canReload: boolean;
		canUpdateProjectPath: boolean;
		canFork: boolean;
		canForkNow: boolean;
		shadow?: boolean;
		onOpenUserMessageNavigator?: () => void;
		onOpenTerminal?: () => void;
		onOpenGitHistory?: () => void;
		onOpenGitCompare?: () => void;
		onOpenTickets?: () => void;
		onOpenChatMap?: () => void;
		onOpenCanvas?: () => void;
		onOpenPullRequests?: () => void;
		onConfigurePreambles?: () => void;
		onRename: () => void;
		onDetails: () => void;
		onFreshSession?: () => void;
		onReload: () => void;
		onShare: () => void;
		onProjectPath: () => void;
		onSetParent: () => void;
		isArchiveMutationPending: boolean;
		onToggleArchive: () => void;
		onFork: () => void;
		onDelete: () => void;
	}

	let {
		selectedChat,
		isMobileLayout,
		canReload,
		canUpdateProjectPath,
		canFork,
		canForkNow,
		shadow = false,
		onOpenUserMessageNavigator,
		onOpenTerminal,
		onOpenGitHistory,
		onOpenGitCompare,
		onOpenTickets,
		onOpenChatMap,
		onOpenCanvas,
		onOpenPullRequests,
		onConfigurePreambles,
		onRename,
		onDetails,
		onFreshSession,
		onReload,
		onShare,
		onProjectPath,
		onSetParent,
		isArchiveMutationPending,
		onToggleArchive,
		onFork,
		onDelete,
	}: CurrentChatMenuProps = $props();

	const triggerLabel = $derived(
		isMobileLayout ? m.sidebar_actions_settings() : m.sidebar_chat_more_actions(),
	);
	const railClass = $derived(cn(FLOATING_TOOLBAR_RAIL_CLASS, !shadow && 'shadow-none'));
	let open = $state(false);
	let previousChatId: string | null = null;

	$effect(() => {
		const chatId = selectedChat?.id ?? null;
		if (chatId !== previousChatId) {
			previousChatId = chatId;
			open = false;
		}
	});
</script>

<DropdownMenu bind:open>
	<div class={railClass}>
		<DropdownMenuTrigger class={FLOATING_ICON_TRIGGER_CLASS} aria-label={triggerLabel}>
			<EllipsisVertical class="h-3.5 w-3.5" />
		</DropdownMenuTrigger>
	</div>
	<DropdownMenuContent align="end">
		<CurrentChatMenuItems
			{selectedChat}
			{canReload}
			{canUpdateProjectPath}
			{canFork}
			{canForkNow}
			{onOpenUserMessageNavigator}
			{onOpenTerminal}
			{onOpenGitHistory}
			{onOpenGitCompare}
			{onOpenTickets}
			{onOpenChatMap}
			{onOpenCanvas}
			{onOpenPullRequests}
			{onConfigurePreambles}
			{onRename}
			{onDetails}
			{onFreshSession}
			{onReload}
			{onShare}
			{onProjectPath}
			{onSetParent}
			{isArchiveMutationPending}
			{onToggleArchive}
			{onFork}
			{onDelete}
		/>
	</DropdownMenuContent>
</DropdownMenu>
