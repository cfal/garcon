<script lang="ts">
	import ChevronRight from '@lucide/svelte/icons/chevron-right';
	import { GarconScriptToolUseMessage, parseGarconScriptResultContent } from '$shared/chat-types';
	import {
		scriptCommandStatus, scriptCommandStatusLabel, scriptRequestViewIdForRow,
		SCRIPT_ACTIVITY_UNAVAILABLE, type ScriptActivityState,
	} from './script-command-status.js';
	import type { ConversationFeedMessageRenderItem, ConversationFeedRenderModel } from '$lib/chat/transcript/conversation-feed-items.js';
	import { summarizeToolUses } from '$lib/chat/tools/tool-use-summary.js';
	import { cn } from '$lib/utils/cn';
	import type { ToolGroupVirtualFeedItem } from './conversation-feed-virtual-items.js';

	interface Props {
		item: ToolGroupVirtualFeedItem;
		renderModel: ConversationFeedRenderModel;
		scriptActivityState?: ScriptActivityState;
		onToggle: (memberIds: readonly string[], expanded: boolean) => void;
	}

	function messageMembers(group: ToolGroupVirtualFeedItem): ConversationFeedMessageRenderItem[] {
		const messages: ConversationFeedMessageRenderItem[] = [];
		for (const member of group.members) {
			if (member.item.kind === 'message') messages.push(member.item);
		}
		return messages;
	}

	let { item, onToggle, renderModel, scriptActivityState = SCRIPT_ACTIVITY_UNAVAILABLE }: Props = $props();
	let button: HTMLButtonElement;
	const toolMessages = $derived(messageMembers(item));
	const memberIds = $derived(item.members.map((member) => member.item.id));
	const summary = $derived(summarizeToolUses(toolMessages));

	const scripts = $derived(toolMessages.flatMap(({ message, id, ordinal }) =>
		message instanceof GarconScriptToolUseMessage ? [{
			message, id, ordinal,
			result: parseGarconScriptResultContent(renderModel.toolResultByUseRowId.get(id)?.content),
		}] : [],
	));

	const states = $derived.by(() => {
		const labels = new Set<string>();
		for (const { message, id, ordinal, result } of scripts) {
			const status = scriptCommandStatus(scriptActivityState, {
				toolId: message.toolId, requestViewId: scriptRequestViewIdForRow(id), requestOrdinal: ordinal,
			}, result);
			if (status.kind === 'active' || (result && result.status !== 'ok')) {
				labels.add(scriptCommandStatusLabel(status));
			}
		}
		return [...labels];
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
		<span class="min-w-0 break-words">
			{summary.label}{#if states.length}
				<span class="font-medium not-italic">{' · ' + states.join(' · ')}</span>
			{/if}
		</span>
	</button>
	{#if item.expanded || item.spacingAfter === 'transcript'}
		<div aria-hidden="true" class="h-2 sm:h-3"></div>
	{/if}
</div>
