<script lang="ts">
	import Archive from '@lucide/svelte/icons/archive';
	import Edit2 from '@lucide/svelte/icons/pencil';
	import FolderOpen from '@lucide/svelte/icons/folder-open';
	import GitFork from '@lucide/svelte/icons/git-fork';
	import GitBranch from '@lucide/svelte/icons/git-branch';
	import GitCompareArrows from '@lucide/svelte/icons/git-compare-arrows';
	import History from '@lucide/svelte/icons/history';
	import Terminal from '@lucide/svelte/icons/terminal';
	import Tickets from '@lucide/svelte/icons/tickets';
	import Waypoints from '@lucide/svelte/icons/waypoints';
	import PanelsTopLeft from '@lucide/svelte/icons/panels-top-left';
	import GitPullRequest from '@lucide/svelte/icons/git-pull-request';
	import Info from '@lucide/svelte/icons/info';
	import ListIcon from '@lucide/svelte/icons/list';
	import ListPlus from '@lucide/svelte/icons/list-plus';
	import RefreshCw from '@lucide/svelte/icons/refresh-cw';
	import Share2 from '@lucide/svelte/icons/share-2';
	import Trash2 from '@lucide/svelte/icons/trash-2';
	import {
		dropdownMenuPrimitives,
		type MenuPrimitives,
	} from '$lib/components/ui/menu-primitives.js';
	import type { ChatSessionRecord } from '$lib/chat/sessions/chat-session-types';
	import * as m from '$lib/paraglide/messages.js';

	let {
		menu = dropdownMenuPrimitives,
		selectedChat,
		canReload,
		canUpdateProjectPath,
		canFork,
		canForkNow,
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
	}: {
		menu?: MenuPrimitives;
		selectedChat: ChatSessionRecord | null;
		canReload: boolean;
		canUpdateProjectPath: boolean;
		canFork: boolean;
		canForkNow: boolean;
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
	} = $props();

	const hasWorkspaceCommands = $derived(
		Boolean(
			onOpenTerminal ||
			onOpenGitHistory ||
			onOpenGitCompare ||
			onOpenTickets ||
			onOpenChatMap ||
			onOpenCanvas ||
			onOpenPullRequests,
		),
	);
</script>

{#if onOpenTerminal}
	<menu.Item onSelect={onOpenTerminal}>
		<Terminal />
		{m.workspace_open_terminal()}
	</menu.Item>
{/if}
{#if onOpenGitHistory}
	<menu.Item onSelect={onOpenGitHistory}>
		<History />
		{m.workspace_open_git_history()}
	</menu.Item>
{/if}
{#if onOpenGitCompare}
	<menu.Item onSelect={onOpenGitCompare}>
		<GitCompareArrows />
		{m.workspace_open_git_compare()}
	</menu.Item>
{/if}
{#if onOpenTickets}
	<menu.Item onSelect={onOpenTickets}>
		<Tickets />
		{m.workspace_open_tickets()}
	</menu.Item>
{/if}
{#if onOpenChatMap}
	<menu.Item onSelect={onOpenChatMap}>
		<Waypoints />
		{m.workspace_open_chat_map()}
	</menu.Item>
{/if}
{#if onOpenCanvas}
	<menu.Item onSelect={onOpenCanvas}>
		<PanelsTopLeft />
		{m.workspace_open_chat_canvas()}
	</menu.Item>
{/if}
{#if onOpenPullRequests}
	<menu.Item onSelect={onOpenPullRequests}>
		<GitPullRequest />
		{m.workspace_open_pull_requests()}
	</menu.Item>
{/if}

{#if selectedChat}
	{#if hasWorkspaceCommands}
		<menu.Separator />
	{/if}
	{#if onOpenUserMessageNavigator}
		<menu.Item onSelect={onOpenUserMessageNavigator}>
			<ListIcon />
			{m.chat_user_message_navigator_menu()}
		</menu.Item>
	{/if}
	<menu.Item onSelect={onShare}>
		<Share2 />
		{m.share_button()}
	</menu.Item>
	<menu.Item onSelect={onDetails}>
		<Info />
		{m.sidebar_chats_details()}
	</menu.Item>
	{#if onConfigurePreambles}
		<menu.Item onSelect={onConfigurePreambles}>
			<ListPlus />
			{m.sidebar_chats_configure_preambles()}
		</menu.Item>
	{/if}
	{#if canFork}
		<menu.Item disabled={!canForkNow} onSelect={() => canForkNow && onFork()}>
			<GitFork />
			{m.sidebar_chats_fork()}
		</menu.Item>
	{/if}
	<menu.Item onSelect={onRename}>
		<Edit2 />
		{m.sidebar_tooltips_edit_chat_name()}
	</menu.Item>
	{#if canUpdateProjectPath}
		<menu.Item
			disabled={selectedChat.isProcessing}
			onSelect={() => !selectedChat.isProcessing && onProjectPath()}
		>
			<FolderOpen />
			{m.sidebar_project_path_menu_item()}
		</menu.Item>
	{/if}
	{#if selectedChat.status !== 'draft'}
		<menu.Item onSelect={onSetParent}>
			<GitBranch />
			{m.chat_parent_title()}
		</menu.Item>
	{/if}
	{#if onFreshSession}
		<menu.Item onSelect={onFreshSession}>
			<RefreshCw />
			{m.chat_session_fresh()}
		</menu.Item>
	{/if}
	{#if canReload}
		<menu.Item
			disabled={selectedChat.isProcessing}
			onSelect={() => !selectedChat.isProcessing && onReload()}
		>
			<RefreshCw />
			{m.sidebar_chats_reload()}
		</menu.Item>
	{/if}
	{#if selectedChat.status !== 'draft'}
		<menu.Item
			disabled={isArchiveMutationPending}
			onSelect={() => !isArchiveMutationPending && onToggleArchive()}
		>
			<Archive />
			{selectedChat.isArchived ? m.sidebar_chats_unarchive() : m.sidebar_chats_archive()}
		</menu.Item>
	{/if}
	<menu.Separator />
	<menu.Item variant="destructive" onSelect={onDelete}>
		<Trash2 />
		{m.sidebar_tooltips_delete_chat()}
	</menu.Item>
{/if}
