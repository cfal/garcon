<script lang="ts">
	import { getAppShell, getWorkspaceWindowDnd } from '$lib/context';
	import SidebarProjectHeaderRow from './SidebarProjectHeaderRow.svelte';
	import SidebarExecutorHeaderRow from './SidebarExecutorHeaderRow.svelte';
	import SidebarSectionHeaderRow from './SidebarSectionHeaderRow.svelte';
	import SidebarVirtualSortableChatRow from './SidebarVirtualSortableChatRow.svelte';
	import SidebarTreeGuides from './SidebarTreeGuides.svelte';
	import * as m from '$lib/paraglide/messages.js';
	import {
		sidebarChatInset,
		CHAT_ROW_SEPARATOR_SLOT_HEIGHT,
		showsSidebarTreeGuides,
	} from '../../sidebar/display/sidebar-virtual-chat-list';
	import { SidebarWorkspaceChatDragBridge } from './sidebar-workspace-chat-drag-bridge.js';
	import {
		SidebarVirtualSortableChatListState,
		type SidebarVirtualSortableChatListProps,
	} from './sidebar-virtual-sortable-chat-list-state.svelte.js';

	let props: SidebarVirtualSortableChatListProps = $props();
	const {
		actions,
		dockSide = 'left',
		selectedChatId,
		currentTime,
		isMobile,
		isFiltered,
		isMultiSelectMode,
		isMultiSelected,
		displayOptions,
		newWindowEdges,
		onToggleProjectCollapsed,
		onNewProjectChat,
		workflowControls,
	} = $derived(props);

	let listWidth = $state(0);
	const list = new SidebarVirtualSortableChatListState({
		appShell: getAppShell(),
		workspaceChatDrag: new SidebarWorkspaceChatDragBridge(getWorkspaceWindowDnd()),
		get props() {
			return props;
		},
	});
</script>

<div
	{@attach list.touchAttachment}
	bind:clientWidth={listWidth}
	class="relative min-h-full"
	style={`height:calc(${list.totalHeight}px + env(safe-area-inset-bottom, 0px));`}
	data-sidebar-virtual-list
	data-sidebar-drag-active={list.draggingChatId !== null ? 'true' : undefined}
	data-sidebar-filtered={isFiltered ? 'true' : 'false'}
>
	<div
		class="absolute inset-x-0 top-0"
		style={`height:${list.virtualSnapshot.sizerSize}px;`}
		data-sidebar-virtual-sizer
		{@attach list.sizerAttachment}
	>
		{#if list.slot && list.sourceDisplayRow}
			<div
				data-sidebar-drop-slot={list.slot.state}
				class={[
					'pointer-events-none absolute flex items-center justify-end rounded-md border border-dashed px-2',
					list.slot.state === 'target'
						? 'border-primary/50 bg-primary/10'
						: 'border-border/70 bg-muted/35',
				]}
				style={`top:${list.slot.top}px;height:${displayOptions.chatItemLayout === 'single-line' ? list.slot.height : Math.max(0, list.slot.height - CHAT_ROW_SEPARATOR_SLOT_HEIGHT)}px;left:${sidebarChatInset(list.sourceDisplayRow, displayOptions.chatItemLayout)}px;right:8px;`}
			>
				{#if list.folded?.foldedCount}<span
						class="rounded-full bg-primary px-2 text-xs text-primary-foreground"
						>{m.sidebar_drag_folded_children({ count: list.folded.foldedCount })}</span
					>{/if}
			</div>
		{/if}
		{#if list.cue}
			{@const cueTitle = list.cue.targetTitle || m.sidebar_chats_unnamed()}
			<div
				data-sidebar-drop-offscreen-cue={list.cue.edge}
				class="pointer-events-none absolute inset-x-2 z-30 truncate rounded-full bg-primary px-3 py-1 text-sm text-primary-foreground"
				style:top={list.cue.edge === 'top'
					? `${list.sample.viewportTop}px`
					: `calc(${list.sample.viewportBottom}px - env(safe-area-inset-bottom, 0px))`}
				class:-translate-y-full={list.cue.edge === 'bottom'}
			>
				{list.cue.position === 'before'
					? m.sidebar_drop_before({ title: cueTitle })
					: m.sidebar_drop_after({ title: cueTitle })}
			</div>
		{/if}
		{#if list.selectedBackgroundItem}
			<div
				aria-hidden="true"
				class={[
					'pointer-events-none absolute inset-x-0 bg-sidebar-chat-item-selected-bg',
					list.animate && list.motion,
				]}
				data-sidebar-drag-animated={list.animate || undefined}
				style:translate={`0 ${list.displacement(list.highlightedIndex ?? -1)}px`}
				style={`top:${list.selectedBackgroundItem.top}px;height:${list.selectedBackgroundItem.height}px;`}
				data-sidebar-virtual-list-selected-background={list.selectedBackgroundItem.key}
			></div>
		{/if}
		{#each list.separatorItems as separator (separator.key)}
			<div
				aria-hidden="true"
				class={['pointer-events-none absolute right-0 z-10 bg-border', list.animate && list.motion]}
				data-sidebar-drag-animated={list.animate || undefined}
				style:translate={`0 ${list.displacement(list.renderedIndexes.get(separator.key) ?? -1)}px`}
				style={`top:${separator.top}px;left:${separator.left}px;height:${separator.height}px;`}
				data-sidebar-virtual-list-separator={separator.key}
			></div>
		{/each}
		{#each list.renderedItems as { row, virtualItem } (row.key)}
			{@const source = list.layout?.source.startIndex === virtualItem.index}
			{@const highlighted = virtualItem.index === list.highlightedIndex}
			<div
				data-sidebar-virtual-item={row.type}
				class={[
					'absolute left-0 right-0 top-0',
					list.animate && !source && list.motion,
					source && !list.slot && 'opacity-65',
					source &&
						list.slot &&
						(isMobile
							? 'z-20 shadow-lg ring-1 ring-border opacity-90'
							: 'pointer-events-none opacity-0'),
				]}
				data-sidebar-drag-animated={(list.animate && !source) || undefined}
				style:translate={`0 ${list.displacement(virtualItem.index)}px`}
				style={`height:${virtualItem.size}px; transform:translateY(${virtualItem.start}px);`}
			>
				{#if row.type === 'executor-header'}
					<SidebarExecutorHeaderRow
						{row}
						separated={virtualItem.index > 0}
						containsSelectedChat={highlighted}
						onToggle={isFiltered ? undefined : onToggleProjectCollapsed}
					/>
				{:else if row.type === 'project-header'}
					<SidebarProjectHeaderRow
						{row}
						{onNewProjectChat}
						containsSelectedChat={highlighted}
						onToggle={isFiltered ? undefined : onToggleProjectCollapsed}
					/>
				{:else if row.type === 'section-header'}
					<SidebarSectionHeaderRow
						{row}
						containsSelectedChat={highlighted}
						onToggle={isFiltered ? undefined : onToggleProjectCollapsed}
					/>
				{:else if row.type === 'chat' || workflowControls}
					{@const sortable = row.type === 'chat' ? row : row.sortable}
					<SidebarVirtualSortableChatRow
						{listWidth}
						row={sortable}
						workflowRow={row.type === 'workflow-run' ? row : undefined}
						{workflowControls}
						instanceId={list.instanceId}
						selectedChatId={list.selectedRunIndex >= 0 ? null : selectedChatId}
						isActiveChat={highlighted ||
							(sortable.contextOnly === true && sortable.chat.id === selectedChatId)}
						{currentTime}
						{isMobile}
						isMultiSelectMode={isMultiSelectMode && !sortable.contextOnly}
						isMultiSelected={isMultiSelected?.(sortable.chat.id) ?? false}
						{displayOptions}
						dragEnabled={list.dragEnabled}
						{dockSide}
						isReordering={list.isReordering}
						reorderEnabled={list.reorderEnabled}
						onToggleBranch={onToggleProjectCollapsed}
						isDragging={list.draggingChatId === sortable.chat.id}
						onDragStart={list.startSidebarDrag}
						onDragSourceUnmount={list.cancelUnmountedDragSource}
						{actions}
						{newWindowEdges}
						onMoveToBoundary={list.moveToBoundary}
						onMoveAdjacent={list.moveAdjacent}
						moveBoundaryLabels={row.tree
							? list.delegatedMoveBoundaryLabels
							: list.moveBoundaryLabels}
					/>
				{/if}
				{#if showsSidebarTreeGuides(row, displayOptions.chatItemLayout)}
					<SidebarTreeGuides {row} contentHeight={virtualItem.size} width={listWidth} />
				{/if}
			</div>
		{/each}
	</div>
</div>
