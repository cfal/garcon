import { onDestroy, onMount, untrack } from 'svelte';
import type { Attachment } from 'svelte/attachments';
import * as m from '$lib/paraglide/messages.js';
import type { DropTargetRecord, Input } from '@atlaskit/pragmatic-drag-and-drop/types';
import type { NewChatProjectTarget } from '$lib/chat/new-chat/new-chat-seed';
import type { AppShellStore } from '$lib/stores/app-shell.svelte.js';
import type { WorkspaceSplitAdmissions } from '$lib/workspace/window-geometry-policy.js';
import { hidesIdleDelegatedChats } from '$lib/sidebar/display/sidebar-idle-delegated-chats';
import type {
	SidebarChatReorderRequest,
	SidebarOrderController,
} from '$lib/sidebar/display/sidebar-order-controller.svelte';
import {
	CHAT_ROW_SEPARATOR_SLOT_HEIGHT,
	computeSidebarSeparatorItems,
	sidebarDisplayRows,
	SIDEBAR_WORKFLOW_RUN_KEY_PREFIX,
	type SidebarVirtualChatRow,
	type SidebarVirtualRow,
} from '../../sidebar/display/sidebar-virtual-chat-list';
import type { SidebarDisplayOptions } from '../../sidebar/display/sidebar-display-options';
import type { SidebarWorkflowControls } from '../../sidebar/display/sidebar-workflow-controls';
import type { PersistedChatOrderGroup } from '$shared/chat-order-contracts';
import {
	mountedElementForScrollTarget,
	pointIsInsideViewport,
	sidebarScrollTargetForChat,
	type SidebarScrollTarget,
} from './sidebar-chat-list-dom';
import {
	bindSidebarAutoScroll,
	bindSidebarDesktopReorder,
} from './sidebar-desktop-reorder-controller.js';
import {
	captureDragPresentation,
	dragPresentationMatches,
	type DragPresentationSnapshot,
} from './sidebar-drag-presentation.js';
import type { SidebarRowActions } from './sidebar-row-actions.js';
import { sidebarFallbackDropInstruction, sidebarPointDropContext } from './sidebar-drop-targets';
import {
	getSidebarChatDragData,
	resolveSidebarDropInstruction,
	type SidebarChatDragData,
	type SidebarDropInstruction,
} from './sidebar-pragmatic-dnd';
import {
	SidebarTouchPressController,
	type SidebarTouchPressSource,
} from './sidebar-touch-press-controller.js';
import { SidebarVirtualChatListController } from './SidebarVirtualChatListController.js';
import { SidebarWorkspaceChatDragBridge } from './sidebar-workspace-chat-drag-bridge.js';
import { clearPendingComposerFocus } from '$lib/components/layout/preserve-composer-focus.js';

export interface SidebarVirtualSortableChatListProps {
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
	displayOptions: SidebarDisplayOptions;
	reorder: SidebarOrderController;
	onPersistReorder: (request: SidebarChatReorderRequest) => void;
	newWindowEdges: WorkspaceSplitAdmissions;
	onToggleProjectCollapsed?: (projectKey: string) => void;
	onNewProjectChat?: (project: NewChatProjectTarget) => void;
	workflowControls?: SidebarWorkflowControls;
}

const desktopBottomPadding = 16;
const mobileBottomPadding = 112;

function filteredMoveBoundaryLabels() {
	return { first: m.sidebar_move_first_filtered(), last: m.sidebar_move_last_filtered() };
}

function rowElementFromTarget(target: EventTarget | null): HTMLElement | null {
	if (!(target instanceof Element)) return null;
	if (target.closest('[data-sidebar-touch-drag-ignore]')) return null;
	return target.closest<HTMLElement>('[data-sidebar-virtual-row]');
}

export class SidebarVirtualSortableChatListState {
	readonly instanceId = Symbol('sidebar-chat-list');
	readonly touchAttachment: Attachment<HTMLElement>;
	readonly sizerAttachment: Attachment<HTMLElement>;

	#activeDrop = $state.raw<SidebarDropInstruction | null>(null);
	#drag = $state.raw<{
		readonly chatId: string;
		readonly presentation: DragPresentationSnapshot;
	} | null>(null);
	#separatorPixelRatio = $state(1);
	#pendingRecenter = $state<string | null>(null);
	#hadPendingMove = false;
	readonly #virtual = new SidebarVirtualChatListController();
	readonly #touchPress = new SidebarTouchPressController({
		canReorder: () => this.reorderEnabled && this.#drag === null,
		canSelect: (chatId) => this.#canLongPressSelect(chatId),
		onSelect: (chatId) => this.props.actions.onEnterMultiSelect?.(chatId),
		viewport: () => this.props.viewportRef,
		scrollBy: (delta) => this.#virtual.scrollBy(delta),
		resolveSource: (target) => this.#resolveTouchSource(target),
		onActivate: (source) => this.#activateTouchDrag(source),
		onMove: (source, x, y) => {
			this.#applyDropInstruction(this.#pointDropInstruction(source, x, y));
		},
		onFinish: (source, x, y) => {
			this.#finishReorder(source.list, this.#pointDropInstruction(source, x, y));
			this.#clearDrag();
		},
		onCancel: () => {
			this.props.reorder.cancel();
			this.#clearDrag();
		},
	});

	readonly #sortableRows = $derived.by(() =>
		this.props.rows.map((row) => (row.type === 'workflow-run' ? row.sortable : row)),
	);
	readonly #displayRows = $derived.by(() =>
		sidebarDisplayRows(this.props.rows, this.props.displayOptions.chatItemLayout),
	);
	readonly #virtualItems = $derived.by(() =>
		this.#virtual.items(this.#virtual.snapshot, this.props.rows),
	);
	readonly #separatorLineHeight = $derived(1 / Math.max(this.#separatorPixelRatio, 1));
	readonly #bottomPadding = $derived.by(() =>
		this.props.isMobile ? mobileBottomPadding : desktopBottomPadding,
	);
	readonly renderedItems = $derived.by(() => {
		let indexesByKey: Map<string, number> | undefined;
		return this.#virtualItems.flatMap((virtualItem) => {
			const row = this.#displayRows[virtualItem.index];
			if (row?.key === virtualItem.key) return [{ row, virtualItem }];
			indexesByKey ??= new Map(this.#displayRows.map((item, index) => [item.key, index]));
			const index = indexesByKey.get(virtualItem.key);
			if (index === undefined) return [];
			return [{ row: this.#displayRows[index], virtualItem: { ...virtualItem, index } }];
		});
	});
	readonly sizerSize = $derived(this.#virtual.snapshot.sizerSize);
	readonly totalHeight = $derived(this.sizerSize + this.#bottomPadding);
	readonly separatorItems = $derived.by(() =>
		this.props.displayOptions.chatItemLayout === 'single-line'
			? []
			: computeSidebarSeparatorItems(
					this.renderedItems.map(({ virtualItem }) => virtualItem),
					this.#displayRows,
					this.#separatorLineHeight,
					this.#separatorPixelRatio,
				),
	);

	readonly selectedRunIndex = $derived.by(() =>
		this.props.rows.findIndex((row) => row.type === 'workflow-run' && row.selected),
	);
	readonly #scrollTarget = $derived.by<SidebarScrollTarget | null>(() => {
		const runIndex = this.selectedRunIndex;
		return runIndex >= 0
			? { index: runIndex, workflowKey: this.props.rows[runIndex].key }
			: this.props.selectedChatId
				? sidebarScrollTargetForChat(this.props.rows, this.props.selectedChatId, 'nearest')
				: null;
	});
	readonly highlightedIndex = $derived.by(() =>
		this.props.isMultiSelectMode ? undefined : this.#scrollTarget?.index,
	);
	readonly selectedBackgroundItem = $derived.by(() => {
		if (this.highlightedIndex === undefined) return null;
		const separatorSlot =
			this.props.displayOptions.chatItemLayout === 'single-line'
				? 0
				: CHAT_ROW_SEPARATOR_SLOT_HEIGHT;

		for (const { row, virtualItem } of this.renderedItems) {
			if (virtualItem.index !== this.highlightedIndex) continue;
			if (row.type !== 'chat' && !(row.type === 'workflow-run' && this.props.workflowControls))
				continue;

			const top = virtualItem.start > 0 ? virtualItem.start - separatorSlot : virtualItem.start;
			return {
				key: row.key ?? virtualItem.key,
				top,
				height: virtualItem.start + virtualItem.size - top,
			};
		}

		return null;
	});

	readonly dragEnabled = $derived.by(() => !this.props.isMultiSelectMode);
	readonly reorderEnabled = $derived.by(
		() =>
			this.dragEnabled &&
			this.props.displayOptions.sortMode === 'manual' &&
			!this.props.reorder.busy,
	);
	readonly moveBoundaryLabels = $derived.by(() => {
		if (this.props.isFiltered) return filteredMoveBoundaryLabels();
		if (
			this.props.displayOptions.nestDelegatedChats ||
			this.props.displayOptions.groupingFields.some((field) => field.enabled)
		) {
			return { first: m.sidebar_move_first_group(), last: m.sidebar_move_last_group() };
		}
		return undefined;
	});
	readonly delegatedMoveBoundaryLabels = $derived.by(() =>
		hidesIdleDelegatedChats(this.props.displayOptions)
			? filteredMoveBoundaryLabels()
			: this.moveBoundaryLabels,
	);
	readonly indicatorIndex = $derived.by(() => {
		const drop = this.#activeDrop;
		if (!drop) return -1;
		let index = this.#sortableRows.findIndex(
			(row) => row.type === 'chat' && row.chat.id === drop.targetChatId,
		);
		if (index < 0 || drop.closestEdge === 'top') return index;
		const rows = this.props.rows;
		const depth = rows[index].depth;
		while (index + 1 < rows.length && rows[index + 1].depth > depth) index++;
		return index;
	});
	readonly indicatorOnTop = $derived(this.#activeDrop?.closestEdge === 'top');
	readonly #desktopViewport = $derived.by(() =>
		this.props.isMobile ? null : this.props.viewportRef,
	);
	readonly #autoScrollViewport = $derived.by(() =>
		this.props.viewportHeight > 0 &&
		this.totalHeight > this.props.viewportHeight &&
		this.props.rows.length > 0
			? this.#desktopViewport
			: null,
	);

	constructor(
		private readonly options: {
			readonly appShell: Pick<AppShellStore, 'onSidebarRecenterRequested'>;
			readonly workspaceChatDrag: SidebarWorkspaceChatDragBridge;
			get props(): SidebarVirtualSortableChatListProps;
		},
	) {
		this.touchAttachment = this.#touchPress.attach;
		this.sizerAttachment = this.#virtual.sizer;
		$effect(() => {
			const drag = this.#drag;
			if (!drag) return;
			const { chatId } = drag;
			const source = this.#chatRowForId(chatId);
			if (!source) {
				untrack(() => {
					this.options.workspaceChatDrag.endIfOwned(chatId);
					this.props.reorder.cancel();
					this.#touchPress.cancel();
					this.#clearDrag();
				});
				return;
			}
			const reorder = this.props.reorder;
			if (!reorder.activeList) return;
			if (
				!this.reorderEnabled ||
				reorder.dragPresentationChanged ||
				!dragPresentationMatches(drag.presentation, this.#sortableRows) ||
				!source.reorderScopeIds.includes(source.chat.id)
			) {
				untrack(() => {
					reorder.cancel();
					this.#touchPress.cancel();
					this.#activeDrop = null;
				});
				return;
			}
			untrack(() => {
				if (this.#activeDrop) this.#applyDropInstruction(this.#activeDrop);
			});
		});
		$effect.pre(() => {
			const hasPendingMove = this.props.reorder.hasPendingMove;
			const geometry = {
				rows: this.props.rows,
				chatItemLayout: this.props.displayOptions.chatItemLayout,
				showProjectPath: this.props.displayOptions.showProjectPath,
				chatFontScale: this.props.displayOptions.chatFontScale,
				uiScale: this.props.displayOptions.uiScale ?? 1,
				densityScale: this.props.displayOptions.densityScale ?? 1,
				preserveScrollOffset: this.#hadPendingMove !== hasPendingMove,
			};
			this.#hadPendingMove = hasPendingMove;
			untrack(() => this.#virtual.update(geometry));
		});
		$effect(() => {
			const element = this.props.viewportRef;
			if (!element) return;
			return this.#virtual.viewport(element);
		});
		$effect(() => {
			if (!this.#pendingRecenter) return;
			if (
				this.#pendingRecenter !== this.props.selectedChatId ||
				(this.props.viewportRef && this.#scrollSelectionIntoView())
			)
				this.#pendingRecenter = null;
		});
		$effect(() => {
			const element = this.#autoScrollViewport;
			if (!element) return;
			return bindSidebarAutoScroll(element, this.instanceId, () => this.reorderEnabled);
		});
		$effect(() => {
			const viewport = this.#desktopViewport;
			if (!viewport) return;
			return bindSidebarDesktopReorder(viewport, {
				instanceId: this.instanceId,
				canReorder: () => this.reorderEnabled,
				preview: (source, dropTargets, input) => this.#previewDrop(source, dropTargets, input),
				finish: (source, dropTargets, input) => this.#finishDrop(source, dropTargets, input),
			});
		});
		onMount(() =>
			this.options.appShell.onSidebarRecenterRequested(() => {
				const chatId = this.props.selectedChatId;
				this.#pendingRecenter = chatId && !this.#scrollSelectionIntoView() ? chatId : null;
			}),
		);
		onMount(() => {
			const syncPixelRatio = () => {
				this.#separatorPixelRatio = window.devicePixelRatio || 1;
			};
			syncPixelRatio();
			window.addEventListener('resize', syncPixelRatio);
			return () => window.removeEventListener('resize', syncPixelRatio);
		});
		onDestroy(() => {
			this.props.reorder.cancel();
			this.options.workspaceChatDrag.endIfOwned(this.#drag?.chatId ?? null);
			this.#virtual.destroy();
		});
	}

	private get props(): SidebarVirtualSortableChatListProps {
		return this.options.props;
	}

	isDragging(chatId: string): boolean {
		return this.#drag?.chatId === chatId;
	}

	readonly startSidebarDrag = (row: SidebarVirtualChatRow): void => {
		if (!this.dragEnabled) return;
		this.#touchPress.cancel();
		this.#beginDrag(row.chat.id);
		if (this.reorderEnabled) {
			this.props.reorder.begin(row.list, row.chat.id, { ids: row.reorderScopeIds });
		}
		if ('run' in row.chat) this.options.workspaceChatDrag.beginRun(row.chat.run.runId);
		else this.options.workspaceChatDrag.begin(row.chat.id);
	};

	readonly cancelUnmountedDragSource = (chatId: string): void => {
		this.#touchPress.sourceUnmounted(chatId);
		if (this.#drag?.chatId !== chatId || this.#chatRowForId(chatId)) return;
		if (!this.reorderEnabled) return;
		if (this.props.reorder.activeList) this.props.reorder.cancel();
		this.#clearDrag();
		this.options.workspaceChatDrag.endIfOwned(chatId);
	};

	readonly moveToBoundary = (row: SidebarVirtualChatRow, boundary: 'start' | 'end'): void => {
		if (!this.reorderEnabled) return;
		this.#persistReorderRequest(
			this.props.reorder.moveToBoundary({ list: row.list, chatId: row.chat.id, boundary }),
		);
	};

	readonly moveAdjacent = (row: SidebarVirtualChatRow, offset: -1 | 1): void => {
		if (!this.reorderEnabled) return;
		this.#persistReorderRequest(
			this.props.reorder.moveAdjacent({ list: row.list, chatId: row.chat.id, offset }),
		);
	};

	#canLongPressSelect(chatId: string): boolean {
		const row = this.#chatRowForId(chatId);
		return (
			this.props.isMobile &&
			!this.props.isMultiSelectMode &&
			this.#drag === null &&
			this.props.actions.onEnterMultiSelect !== undefined &&
			!row?.key.startsWith(SIDEBAR_WORKFLOW_RUN_KEY_PREFIX) &&
			row?.contextOnly !== true
		);
	}

	#resolveTouchSource(target: EventTarget | null): SidebarTouchPressSource | null {
		const chatId = rowElementFromTarget(target)?.dataset.sidebarVirtualRow;
		const row = chatId ? this.#chatRowForId(chatId) : null;
		return row && { chatId: row.chat.id, reorder: this.#touchReorderSource(row) };
	}

	#activateTouchDrag(source: SidebarChatDragData): void {
		this.#beginDrag(source.chatId);
		this.props.reorder.begin(source.list, source.chatId, {
			ids: this.#chatRowForId(source.chatId)?.reorderScopeIds ?? [source.chatId],
		});
	}

	#touchReorderSource(row: SidebarVirtualChatRow): SidebarChatDragData | null {
		if (!row.reorderScopeKey || !row.reorderScopeIds.includes(row.chat.id)) return null;
		return getSidebarChatDragData({
			chatId: row.chat.id,
			list: row.list,
			reorderScopeKey: row.reorderScopeKey,
			index: -1,
			instanceId: this.instanceId,
		});
	}

	#chatRowForId(chatId: string): SidebarVirtualChatRow | null {
		for (const row of this.#sortableRows) {
			if (row.type === 'chat' && row.chat.id === chatId) return row;
		}
		return null;
	}

	#beginDrag(chatId: string): void {
		clearPendingComposerFocus();
		this.#activeDrop = null;
		this.#drag = { chatId, presentation: captureDragPresentation(this.#sortableRows) };
	}

	#clearDrag(): void {
		this.#activeDrop = null;
		this.#drag = null;
	}

	#pointDropInstruction(
		source: SidebarChatDragData,
		clientX: number,
		clientY: number,
	): SidebarDropInstruction | null {
		const context = sidebarPointDropContext(
			this.props.viewportRef,
			this.instanceId,
			source,
			clientX,
			clientY,
			this.#sortableRows,
		);
		return sidebarFallbackDropInstruction(source, context, this.#activeDrop);
	}

	#desktopDropInstruction(
		source: SidebarChatDragData,
		dropTargets: DropTargetRecord[],
		input: Input,
	): SidebarDropInstruction | null {
		const viewportRef = this.props.viewportRef;
		if (!viewportRef || !pointIsInsideViewport(viewportRef, input.clientX, input.clientY))
			return null;
		return (
			resolveSidebarDropInstruction(source, dropTargets) ??
			this.#pointDropInstruction(source, input.clientX, input.clientY)
		);
	}

	#isCurrentDrop(instruction: SidebarDropInstruction): boolean {
		const source = this.#chatRowForId(instruction.sourceChatId);
		const target = this.#chatRowForId(instruction.targetChatId);
		return (
			source?.reorderScopeKey === instruction.sourceScopeKey &&
			target?.reorderScopeKey === instruction.sourceScopeKey &&
			source.reorderScopeIds.includes(target.chat.id)
		);
	}

	#applyDropInstruction(instruction: SidebarDropInstruction | null): void {
		const reorder = this.props.reorder;
		if (!instruction || !this.#isCurrentDrop(instruction)) {
			reorder.clearPreview();
			this.#activeDrop = null;
			return;
		}
		const valid = reorder.preview({
			list: instruction.sourceList,
			sourceChatId: instruction.sourceChatId,
			targetChatId: instruction.targetChatId,
			closestEdge: instruction.closestEdge,
		});
		this.#activeDrop = valid ? instruction : null;
	}

	#persistReorderRequest(request: SidebarChatReorderRequest | null): void {
		if (request) this.props.onPersistReorder(request);
	}

	#finishReorder(list: PersistedChatOrderGroup, instruction: SidebarDropInstruction | null): void {
		if (!instruction) {
			this.props.reorder.cancel();
			return;
		}
		this.#applyDropInstruction(instruction);
		this.#persistReorderRequest(this.props.reorder.finish(list));
	}

	#previewDrop(
		source: SidebarChatDragData,
		dropTargets: DropTargetRecord[],
		input: Input,
	): void {
		if (this.#drag?.chatId !== source.chatId) return;
		if (!this.reorderEnabled || this.props.reorder.activeChatId !== source.chatId) return;
		this.#applyDropInstruction(this.#desktopDropInstruction(source, dropTargets, input));
	}

	#finishDrop(
		source: SidebarChatDragData,
		dropTargets: DropTargetRecord[],
		input: Input,
	): void {
		if (this.#drag?.chatId !== source.chatId) return;
		if (this.reorderEnabled && this.props.reorder.activeChatId === source.chatId) {
			const viewportRef = this.props.viewportRef;
			const accepted = dropTargets.some(
				({ element, isActiveDueToStickiness }) =>
					element === viewportRef && !isActiveDueToStickiness,
			);
			const instruction = accepted
				? this.#desktopDropInstruction(source, dropTargets, input)
				: null;
			this.#finishReorder(source.list, instruction);
		}

		this.#clearDrag();
		setTimeout(() => {
			this.options.workspaceChatDrag.endIfOwned(source.chatId);
		}, 0);
	}

	#scrollSelectionIntoView(): boolean {
		const target = this.#scrollTarget;
		if (!target) return false;
		const viewportRef = this.props.viewportRef;
		if (viewportRef) {
			const targetEl = mountedElementForScrollTarget(viewportRef, target);
			if (targetEl) {
				const viewportBox = viewportRef.getBoundingClientRect();
				const targetBox = targetEl.getBoundingClientRect();
				if (targetBox.top >= viewportBox.top && targetBox.bottom <= viewportBox.bottom) return true;
			}
		}
		return untrack(() => this.#virtual.scrollToIndex(target.index)).kind === 'scheduled';
	}
}
