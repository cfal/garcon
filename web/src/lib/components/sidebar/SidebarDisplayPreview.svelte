<script lang="ts">
	import ChatSummary from '../chat/ChatSummary.svelte';
	import SidebarExecutorHeaderRow from './SidebarExecutorHeaderRow.svelte';
	import SidebarProjectHeaderRow from './SidebarProjectHeaderRow.svelte';
	import SidebarSectionHeaderRow from './SidebarSectionHeaderRow.svelte';
	import SidebarBranchBadge from './SidebarBranchBadge.svelte';
	import SidebarDelegationArrow from './SidebarDelegationArrow.svelte';
	import SidebarTreeGuides from './SidebarTreeGuides.svelte';
	import { buildSidebarChatListProjection } from '$lib/sidebar/display/sidebar-row-model';
	import {
		estimateSidebarVirtualRowSize,
		showsSidebarTreeGuides,
		sidebarChatInset,
		sidebarDisplayRows,
	} from '$lib/sidebar/display/sidebar-virtual-chat-list';
	import type { SidebarDisplayOptions } from '$lib/sidebar/display/sidebar-display-options';
	import {
		describePreviewChat,
		PREVIEW_REMOTE_EXECUTOR_ID,
		SIDEBAR_PREVIEW_CHATS,
		SIDEBAR_PREVIEW_NOW,
	} from './sidebar-preview-chats';
	import * as m from '$lib/paraglide/messages.js';
	let { options, width = 320 }: { options: SidebarDisplayOptions; width?: number } = $props();
	const projection = $derived(
		buildSidebarChatListProjection({
			...options,
			allChats: SIDEBAR_PREVIEW_CHATS,
			currentTime: SIDEBAR_PREVIEW_NOW,
		}),
	);
	const displayRows = $derived(
		sidebarDisplayRows(projection.rowModel.rows, options.chatItemLayout),
	);
	const summary = $derived.by(() => {
		const titles: string[] = [];
		for (const row of projection.rowModel.rows) {
			if (row.type === 'chat' && !('run' in row.chat)) titles.push(describePreviewChat(row.chat));
		}
		return m.sidebar_display_preview_summary({
			count: titles.length,
			total: SIDEBAR_PREVIEW_CHATS.length,
			titles: titles.join('; '),
		});
	});
</script>

<div class="min-w-0" data-sidebar-display-preview>
	<h3 class="sr-only text-sm font-medium md:not-sr-only md:mb-2">{m.sidebar_display_preview()}</h3>
	<div
		class="max-h-[202px] w-full max-w-full overflow-y-auto rounded-lg border border-border bg-card max-md:[@media(max-height:40rem)]:max-h-[122px] md:max-h-[calc(92dvh-13rem)] md:w-(--preview-width)"
		style:--preview-width={`${width}px`}
	>
		<div inert>
			{#each displayRows as row (row.key)}
				{@const height = estimateSidebarVirtualRowSize(
					row,
					options.chatItemLayout,
					options.showProjectPath,
					options.chatFontScale,
				)}
				<div class="relative" style={`height:${height}px`}>
					{#if row.type === 'executor-header'}<SidebarExecutorHeaderRow {row} preview />
					{:else if row.type === 'project-header'}<SidebarProjectHeaderRow {row} preview />
					{:else if row.type === 'section-header'}<SidebarSectionHeaderRow {row} />
					{:else if row.type === 'chat' && !('run' in row.chat)}
						<div
							class="flex h-full items-center border-b border-border/50 pr-2"
							style={`padding-left:${sidebarChatInset(row, options.chatItemLayout)}px`}
							data-typography-chat-list
						>
							<div class="min-w-0 flex-1">
								<ChatSummary
									session={row.chat}
									variant="sidebar"
									currentTime={SIDEBAR_PREVIEW_NOW}
									showTimestamp
									showProjectPath={options.showProjectPath}
									chatItemLayout={options.chatItemLayout}
									executorLabel={!row.executorGrouped &&
									row.chat.executorId === PREVIEW_REMOTE_EXECUTOR_ID
										? 'Remote'
										: undefined}
								>
									{#snippet titlePrefix()}
										{#if row.tree && options.chatItemLayout !== 'single-line'}
											<SidebarDelegationArrow depth={row.tree.delegationDepth} />
										{/if}
									{/snippet}
									{#snippet titleBadge()}
										<SidebarBranchBadge branch={row.branch} />
									{/snippet}
								</ChatSummary>
							</div>
						</div>
					{/if}
					{#if showsSidebarTreeGuides(row, options.chatItemLayout)}
						<SidebarTreeGuides
							{row}
							contentHeight={row.type === 'chat' ? height - 1 : height}
							{width}
						/>
					{/if}
				</div>
			{/each}
		</div>
	</div>
	<span class="sr-only">{summary}</span>
</div>
