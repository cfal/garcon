<script lang="ts">
	import type { SidebarRowActions } from './sidebar-row-actions.js';
	import type { NewChatProjectTarget } from '$lib/chat/new-chat/new-chat-seed';
	import { onDestroy, onMount } from 'svelte';
	import { getAppShell, getWorkspaceWindowDnd } from '$lib/context';
	import SidebarProjectHeaderRow from './SidebarProjectHeaderRow.svelte';
	import SidebarExecutorHeaderRow from './SidebarExecutorHeaderRow.svelte';
	import SidebarSectionHeaderRow from './SidebarSectionHeaderRow.svelte';
	import SidebarVirtualSortableChatRow from './SidebarVirtualSortableChatRow.svelte';
	import SidebarTreeGuides from './SidebarTreeGuides.svelte';
	import {
		showsSidebarTreeGuides,
		type SidebarVirtualRow,
	} from '../../sidebar/display/sidebar-virtual-chat-list';
	import {
		DEFAULT_SIDEBAR_DISPLAY_OPTIONS,
		type SidebarDisplayOptions,
	} from '../../sidebar/display/sidebar-display-options';
	import type { SidebarWorkflowControls } from '../../sidebar/display/sidebar-workflow-controls';
	import {
		type SidebarChatReorderRequest,
		type SidebarOrderController,
	} from '$lib/sidebar/display/sidebar-order-controller.svelte';
	import type { WorkspaceSplitAdmissions } from '$lib/workspace/window-geometry-policy.js';
	import { SidebarWorkspaceChatDragBridge } from './sidebar-workspace-chat-drag-bridge.js';
	import { SidebarVirtualSortableChatListState } from './sidebar-virtual-sortable-chat-list-state.svelte.js';

	interface SidebarVirtualSortableChatListProps {
		actions: SidebarRowActions;
		rows: SidebarVirtualRow[];
		viewportRef: HTMLElement | null;
		viewportHeight: number;
		selectedChatId: string | null;
		currentTime: Date;
		isMobile: boolean;
		isFiltered: boolean;
		isMultiSelectMode?: boolean;
		isMultiSelected?: (chatId: string) => boolean;
		displayOptions?: SidebarDisplayOptions;
		reorder: SidebarOrderController;
		onPersistReorder: (request: SidebarChatReorderRequest) => void;
		newWindowEdges: WorkspaceSplitAdmissions;
		onToggleProjectCollapsed?: (projectKey: string) => void;
		onNewProjectChat?: (project: NewChatProjectTarget) => void;
		workflowControls?: SidebarWorkflowControls;
	}

	let {
		actions,
		rows,
		viewportRef,
		viewportHeight,
		selectedChatId,
		currentTime,
		isMobile,
		isFiltered,
		isMultiSelectMode = false,
		isMultiSelected,
		displayOptions = DEFAULT_SIDEBAR_DISPLAY_OPTIONS,
		reorder,
		onPersistReorder,
		newWindowEdges,
		onToggleProjectCollapsed,
		onNewProjectChat,
		workflowControls,
	}: SidebarVirtualSortableChatListProps = $props();

	let listWidth = $state(0);
	const list = new SidebarVirtualSortableChatListState({
		appShell: getAppShell(),
		workspaceChatDrag: new SidebarWorkspaceChatDragBridge(getWorkspaceWindowDnd()),
		get reorder() {
			return reorder;
		},
		get onPersistReorder() {
			return onPersistReorder;
		},
		get enterMultiSelect() {
			return actions.onEnterMultiSelect;
		},
		get workflowControls() {
			return workflowControls;
		},
		get rows() {
			return rows;
		},
		get viewportRef() {
			return viewportRef;
		},
		get viewportHeight() {
			return viewportHeight;
		},
		get selectedChatId() {
			return selectedChatId;
		},
		get isMobile() {
			return isMobile;
		},
		get isFiltered() {
			return isFiltered;
		},
		get isMultiSelectMode() {
			return isMultiSelectMode;
		},
		get displayOptions() {
			return displayOptions;
		},
	});
	list.watch();
	onMount(() => list.observeRecenterRequests());
	onMount(() => list.observeDevicePixelRatio());
	onDestroy(() => list.dispose());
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
