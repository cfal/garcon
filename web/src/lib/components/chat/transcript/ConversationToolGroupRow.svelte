<script lang="ts">
	import ChevronRight from '@lucide/svelte/icons/chevron-right';
	import {
		ToolResultMessage,
		parseGarconScriptResultContent,
	} from '$shared/chat-types';
	import type {
		ConversationFeedMessageRenderItem,
		ConversationFeedRenderModel,
	} from '$lib/chat/transcript/conversation-feed-items.js';
	import { summarizeToolUses } from '$lib/chat/tools/tool-use-summary.js';
	import { cn } from '$lib/utils/cn';
	import type { ToolGroupVirtualFeedItem } from './conversation-feed-virtual-items.js';
	import {
		SCRIPT_ACTIVITY_UNAVAILABLE,
		scriptGroupStatus,
		scriptRequestViewIdForRow,
		type ScriptActivityState,
		type ScriptCommandMember,
	} from './script-command-status.js';
	import * as m from '$lib/paraglide/messages.js';

	interface Props {
		item: ToolGroupVirtualFeedItem;
		onToggle: (memberIds: readonly string[], expanded: boolean) => void;
		renderModel?: ConversationFeedRenderModel;
		scriptActivityState?: ScriptActivityState;
	}

	function messageMembers(group: ToolGroupVirtualFeedItem): ConversationFeedMessageRenderItem[] {
		const messages: ConversationFeedMessageRenderItem[] = [];
		for (const member of group.members) {
			if (member.item.kind === 'message') messages.push(member.item);
		}
		return messages;
	}

	let {
		item,
		onToggle,
		renderModel,
		scriptActivityState = SCRIPT_ACTIVITY_UNAVAILABLE,
	}: Props = $props();
	let button: HTMLButtonElement;
	const toolMessages = $derived(messageMembers(item));
	const memberIds = $derived(item.members.map((member) => member.item.id));
	const summary = $derived(summarizeToolUses(toolMessages));
	const scriptStatus = $derived.by(() => {
		if (!renderModel) return scriptGroupStatus(SCRIPT_ACTIVITY_UNAVAILABLE, []);
		const members: ScriptCommandMember[] = [];
		for (const member of item.members) {
			if (member.item.kind !== 'message') continue;
			const message = member.item.message;
			if (message.type !== 'garcon-script-tool-use') continue;
			const result = renderModel.toolResultByUseRowId.get(member.item.id);
			const content = result instanceof ToolResultMessage
				? parseGarconScriptResultContent(result.content)
				: null;
			members.push({
				toolId: message.toolId,
				requestViewId: scriptRequestViewIdForRow(member.item.id),
				requestOrdinal: member.item.ordinal,
				result: content,
				updates: renderModel.scriptUpdatesByUseRowId.get(member.item.id) ?? [],
			});
		}
		return scriptGroupStatus(scriptActivityState, members);
	});
	const statusAnnouncement = $derived.by(() => {
		const statuses = [
			scriptStatus.waiting ? m.script_tool_waiting() : '',
			scriptStatus.running ? m.script_tool_running() : '',
			scriptStatus.pendingRefresh ? m.script_tool_pending_refresh() : '',
			scriptStatus.unavailable ? m.script_tool_status_unavailable() : '',
			scriptStatus.error ? m.script_tool_failed() : '',
			scriptStatus.unknown ? m.script_tool_unknown() : '',
		].filter(Boolean);
		return statuses.length > 0
			? m.script_tool_status_announcement({ status: statuses.join('. ') })
			: '';
	});

	function toggleGroup(): void {
		if (item.expanded) button.focus({ preventScroll: true });
		onToggle(memberIds, !item.expanded);
	}
</script>

<div class="flow-root">
	<button
		bind:this={button}
		type="button"
		data-chat-tool-group
		data-chat-tool-group-count={summary.count}
		data-chat-anchor-id={item.anchorId}
		aria-expanded={item.expanded}
		onclick={toggleGroup}
		class="typography-chat-prose flex w-full min-w-0 items-center gap-1.5 text-left text-sm italic text-foreground focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
	>
		<span class="relative h-4 w-2 shrink-0" aria-hidden="true">
			<ChevronRight
				class={cn(
					'absolute -left-1 top-0 size-4 transition-transform',
					item.expanded && 'rotate-90',
				)}
			/>
		</span>
		<span class="min-w-0 break-words">{summary.label}</span>
		{#if scriptStatus.waiting}
			<span class="shrink-0 text-[11px] text-status-warning-foreground" data-script-group-status="waiting">
				{m.script_tool_waiting()}
			</span>
		{/if}
		{#if scriptStatus.running}
			<span class="shrink-0 text-[11px] text-muted-foreground" data-script-group-status="running">
				{m.script_tool_running()}
			</span>
		{/if}
		{#if scriptStatus.pendingRefresh}
			<span class="shrink-0 text-[11px] text-muted-foreground" data-script-group-status="pending-refresh">
				{m.script_tool_pending_refresh()}
			</span>
		{/if}
		{#if scriptStatus.unavailable}
			<span class="shrink-0 text-[11px] text-muted-foreground" data-script-group-status="unavailable">
				{m.script_tool_status_unavailable()}
			</span>
		{/if}
		{#if scriptStatus.error}
			<span class="shrink-0 text-[11px] text-status-error-foreground" data-script-group-status="error">
				{m.script_tool_failed()}
			</span>
		{/if}
		{#if scriptStatus.unknown}
			<span class="shrink-0 text-[11px] text-status-warning-foreground" data-script-group-status="unknown">
				{m.script_tool_unknown()}
			</span>
		{/if}
	</button>
	{#if !item.expanded && statusAnnouncement}
		<span class="sr-only" role="status" aria-live="polite" aria-atomic="true" data-script-group-announcement>
			{statusAnnouncement}
		</span>
	{/if}
	{#if item.expanded || item.spacingAfter === 'transcript'}
		<div aria-hidden="true" class="h-2 sm:h-3"></div>
	{/if}
</div>
