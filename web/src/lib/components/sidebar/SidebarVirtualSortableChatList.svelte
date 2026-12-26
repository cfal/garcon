<script lang="ts">
	import { getAppShell, getWorkspaceWindowDnd } from '$lib/context';
	import SidebarProjectHeaderRow from './SidebarProjectHeaderRow.svelte';
	import SidebarExecutorHeaderRow from './SidebarExecutorHeaderRow.svelte';
	import SidebarSectionHeaderRow from './SidebarSectionHeaderRow.svelte';
	import SidebarVirtualSortableChatRow from './SidebarVirtualSortableChatRow.svelte';
	import SidebarTreeGuides from './SidebarTreeGuides.svelte';
	import { showsSidebarTreeGuides } from '../../sidebar/display/sidebar-virtual-chat-list';
	import { SidebarWorkspaceChatDragBridge } from './sidebar-workspace-chat-drag-bridge.js';
	import {
		SidebarVirtualSortableChatListState,
		type SidebarVirtualSortableChatListProps,
	} from './sidebar-virtual-sortable-chat-list-state.svelte.js';

	let props: SidebarVirtualSortableChatListProps = $props();
	const {
		actions,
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
	style={`height:${list.totalHeight}px;`}
	data-sidebar-virtual-list
	data-sidebar-filtered={isFiltered ? 'true' : 'false'}
>
	<div
		class="absolute inset-x-0 top-0"
		style={`height:${list.sizerSize}px;`}
		data-sidebar-virtual-sizer
		{@attach list.sizerAttachment}
	>
		{#if list.selectedBackgroundItem}
			<div
				aria-hidden="true"
				class="pointer-events-none absolute inset-x-0 bg-sidebar-chat-item-selected-bg"
				style={`top:${list.selectedBackgroundItem.top}px;height:${list.selectedBackgroundItem.height}px;`}
				data-sidebar-virtual-list-selected-background={list.selectedBackgroundItem.key}
			></div>
		{/if}
		{#each list.separatorItems as separator (separator.key)}
			<div
				aria-hidden="true"
				class="pointer-events-none absolute right-0 z-10 bg-border"
				style={`top:${separator.top}px;left:${separator.left}px;height:${separator.height}px;`}
				data-sidebar-virtual-list-separator={separator.key}
			></div>
		{/each}
		{#each list.renderedItems as { row, virtualItem } (row.key)}
			{@const highlighted = virtualItem.index === list.highlightedIndex}
			<div
				data-sidebar-virtual-item={row.type}
				class="absolute left-0 right-0 top-0"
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
						index={virtualItem.index}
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
						reorderEnabled={list.reorderEnabled && sortable.reorderScopeIds.length > 1}
						onToggleBranch={onToggleProjectCollapsed}
						isDragging={list.isDragging(sortable.chat.id)}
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
				{#if virtualItem.index === list.indicatorIndex}
					<div
						class="pointer-events-none absolute inset-x-2 z-20 h-0.5 bg-primary"
						class:top-0={list.indicatorOnTop}
						class:bottom-0={!list.indicatorOnTop}
						data-sidebar-branch-drop-indicator
					></div>
				{/if}
			</div>
		{/each}
	</div>
</div>
