import { untrack } from 'svelte';
import type { Attachment } from 'svelte/attachments';
import * as m from '$lib/paraglide/messages.js';
import type { DropTargetRecord, Input } from '@atlaskit/pragmatic-drag-and-drop/types';
import type { AppShellStore } from '$lib/stores/app-shell.svelte.js';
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
import { sidebarFallbackDropInstruction, sidebarPointDropContext } from './sidebar-drop-targets';
import {
	getSidebarChatDragData,
	isSidebarChatDragData,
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

interface SidebarVirtualSortableChatListOptions {
	readonly appShell: Pick<AppShellStore, 'onSidebarRecenterRequested'>;
	readonly workspaceChatDrag: SidebarWorkspaceChatDragBridge;
	get reorder(): SidebarOrderController;
	get onPersistReorder(): (request: SidebarChatReorderRequest) => void;
	get enterMultiSelect(): ((chatId: string) => void) | undefined;
	get workflowControls(): SidebarWorkflowControls | undefined;
	get rows(): SidebarVirtualRow[];
	get viewportRef(): HTMLElement | null;
	get viewportHeight(): number;
	get selectedChatId(): string | null;
	get isMobile(): boolean;
	get isFiltered(): boolean;
	get isMultiSelectMode(): boolean;
	get displayOptions(): SidebarDisplayOptions;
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

function rowListFromElement(element: HTMLElement): PersistedChatOrderGroup | null {
	const list = element.dataset.sidebarVirtualListRow;
	if (list === 'pinned' || list === 'normal' || list === 'archived') return list;
	return null;
}

function rowScopeFromElement(element: HTMLElement): string | null {
	return element.dataset.sidebarVirtualReorderScope || null;
}

export class SidebarVirtualSortableChatListState {
	readonly instanceId = Symbol('sidebar-chat-list');
	readonly touchAttachment: Attachment<HTMLElement>;
	readonly sizerAttachment: Attachment<HTMLElement>;

	#activeDrop = $state.raw<SidebarDropInstruction | null>(null);
	#draggingChatId = $state<string | null>(null);
	#dragScopeKey: string | null = null;
	#dragPresentation: DragPresentationSnapshot | null = null;
	#separatorPixelRatio = $state(1);
	#pendingRecenter = $state<string | null>(null);
	#hadPendingMove = false;
	readonly #virtual = new SidebarVirtualChatListController();
	readonly #touchPress = new SidebarTouchPressController({
		canReorder: () => this.reorderEnabled && this.#draggingChatId === null,
		canSelect: (chatId) => this.#canLongPressSelect(chatId),
		onSelect: (chatId) => this.options.enterMultiSelect?.(chatId),
		viewport: () => this.options.viewportRef,
		scrollBy: (delta) => this.#virtual.scrollBy(delta),
		resolveSource: (target) => this.#resolveTouchSource(target),
		onActivate: (source) => this.#activateTouchDrag(source),
		onMove: (source, x, y) => {
			this.#applyDropInstruction(this.#pointDropInstruction(source, x, y));
		},
		onFinish: (source, x, y) => {
			this.#finishReorder(source.list, this.#pointDropInstruction(source, x, y));
			this.#clearDragPresentation();
		},
		onCancel: () => {
			this.options.reorder.cancel();
			this.#clearDragPresentation();
		},
	});

	readonly #sortableRows = $derived.by(() =>
		this.options.rows.map((row) => (row.type === 'workflow-run' ? row.sortable : row)),
	);
	readonly #displayRows = $derived.by(() =>
		sidebarDisplayRows(this.options.rows, this.options.displayOptions.chatItemLayout),
	);
	readonly #virtualItems = $derived.by(() =>
		this.#virtual.items(this.#virtual.snapshot, this.options.rows),
	);
	readonly #separatorLineHeight = $derived(1 / Math.max(this.#separatorPixelRatio, 1));
	readonly #bottomPadding = $derived.by(() =>
		this.options.isMobile ? mobileBottomPadding : desktopBottomPadding,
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
		this.options.displayOptions.chatItemLayout === 'single-line'
			? []
			: computeSidebarSeparatorItems(
					this.renderedItems.map(({ virtualItem }) => virtualItem),
					this.#displayRows,
					this.#separatorLineHeight,
					this.#separatorPixelRatio,
				),
	);

	readonly selectedRunIndex = $derived.by(() =>
		this.options.rows.findIndex((row) => row.type === 'workflow-run' && row.selected),
	);
	readonly #scrollTarget = $derived.by<SidebarScrollTarget | null>(() => {
		const runIndex = this.selectedRunIndex;
		return runIndex >= 0
			? { index: runIndex, workflowKey: this.options.rows[runIndex].key }
			: this.options.selectedChatId
				? sidebarScrollTargetForChat(this.options.rows, this.options.selectedChatId, 'nearest')
				: null;
	});
	readonly highlightedIndex = $derived.by(() =>
		this.options.isMultiSelectMode ? undefined : this.#scrollTarget?.index,
	);
	readonly selectedBackgroundItem = $derived.by(() => {
		if (this.highlightedIndex === undefined) return null;
		const separatorSlot =
			this.options.displayOptions.chatItemLayout === 'single-line'
				? 0
				: CHAT_ROW_SEPARATOR_SLOT_HEIGHT;

		for (const { row, virtualItem } of this.renderedItems) {
			if (virtualItem.index !== this.highlightedIndex) continue;
			if (row.type !== 'chat' && !(row.type === 'workflow-run' && this.options.workflowControls))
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

	readonly dragEnabled = $derived.by(() => !this.options.isMultiSelectMode);
	readonly reorderEnabled = $derived.by(
		() =>
			this.dragEnabled &&
			this.options.displayOptions.sortMode === 'manual' &&
			!this.options.reorder.busy,
	);
	readonly moveBoundaryLabels = $derived.by(() => {
		if (this.options.isFiltered) return filteredMoveBoundaryLabels();
		if (
			this.options.displayOptions.nestDelegatedChats ||
			this.options.displayOptions.groupingFields.some((field) => field.enabled)
		) {
			return { first: m.sidebar_move_first_group(), last: m.sidebar_move_last_group() };
		}
		return undefined;
	});
	readonly delegatedMoveBoundaryLabels = $derived.by(() =>
		hidesIdleDelegatedChats(this.options.displayOptions)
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
		const rows = this.options.rows;
		const depth = rows[index].depth;
		while (index + 1 < rows.length && rows[index + 1].depth > depth) index++;
		return index;
	});
	readonly indicatorOnTop = $derived(this.#activeDrop?.closestEdge === 'top');
	readonly #desktopViewport = $derived.by(() =>
		this.options.isMobile ? null : this.options.viewportRef,
	);
	readonly #autoScrollViewport = $derived.by(() =>
		this.options.viewportHeight > 0 &&
		this.totalHeight > this.options.viewportHeight &&
		this.options.rows.length > 0
			? this.#desktopViewport
			: null,
	);

	constructor(private readonly options: SidebarVirtualSortableChatListOptions) {
		this.touchAttachment = this.#touchPress.attach;
		this.sizerAttachment = this.#virtual.sizer;
	}

	watch(): void {
		$effect(() => {
			const chatId = this.#draggingChatId;
			if (!chatId) return;
			const source = this.#chatRowForId(chatId);
			if (!source) {
				untrack(() => {
					this.options.workspaceChatDrag.endIfOwned(chatId);
					this.options.reorder.cancel();
					this.#touchPress.cancel();
					this.#clearDragPresentation();
				});
				return;
			}
			const reorder = this.options.reorder;
			if (!reorder.activeList) return;
			if (
				!this.reorderEnabled ||
				reorder.dragPresentationChanged ||
				!this.#dragPresentation ||
				!dragPresentationMatches(this.#dragPresentation, this.#sortableRows) ||
				source.reorderScopeKey !== this.#dragScopeKey ||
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
			const hasPendingMove = this.options.reorder.hasPendingMove;
			const geometry = {
				rows: this.options.rows,
				chatItemLayout: this.options.displayOptions.chatItemLayout,
				showProjectPath: this.options.displayOptions.showProjectPath,
				chatFontScale: this.options.displayOptions.chatFontScale,
				preserveScrollOffset: this.#hadPendingMove !== hasPendingMove,
			};
			this.#hadPendingMove = hasPendingMove;
			untrack(() => this.#virtual.update(geometry));
		});
		$effect(() => {
			const element = this.options.viewportRef;
			if (!element) return;
			const cleanup = this.#virtual.viewport(element);
			return cleanup;
		});
		$effect(() => {
			if (!this.#pendingRecenter) return;
			if (
				this.#pendingRecenter !== this.options.selectedChatId ||
				(this.options.viewportRef && this.#scrollSelectionIntoView())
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
	}

	observeRecenterRequests(): () => void {
		return this.options.appShell.onSidebarRecenterRequested(() => {
			const chatId = this.options.selectedChatId;
			this.#pendingRecenter = chatId && !this.#scrollSelectionIntoView() ? chatId : null;
		});
	}

	observeDevicePixelRatio(): () => void {
		this.#syncSeparatorPixelRatio();
		window.addEventListener('resize', this.#syncSeparatorPixelRatio);
		return () => window.removeEventListener('resize', this.#syncSeparatorPixelRatio);
	}

	dispose(): void {
		this.options.reorder.cancel();
		this.options.workspaceChatDrag.endIfOwned(this.#draggingChatId);
		this.#virtual.destroy();
	}

	isDragging(chatId: string): boolean {
		return this.#draggingChatId === chatId;
	}

	readonly startSidebarDrag = (row: SidebarVirtualChatRow): void => {
		if (!this.dragEnabled) return;
		this.#touchPress.cancel();
		this.#clearDragPresentation();
		this.#draggingChatId = row.chat.id;
		this.#dragScopeKey = row.reorderScopeKey;
		this.#dragPresentation = captureDragPresentation(this.#sortableRows);
		if (this.reorderEnabled) {
			this.options.reorder.begin(row.list, row.chat.id, { ids: row.reorderScopeIds });
		}
		if ('run' in row.chat) this.options.workspaceChatDrag.beginRun(row.chat.run.runId);
		else this.options.workspaceChatDrag.begin(row.chat.id);
	};

	readonly cancelUnmountedDragSource = (chatId: string): void => {
		this.#touchPress.sourceUnmounted(chatId);
		if (this.#draggingChatId !== chatId || this.#chatRowForId(chatId)) return;
		if (!this.reorderEnabled) return;
		if (this.options.reorder.activeList) this.options.reorder.cancel();
		this.#clearDragPresentation();
		this.options.workspaceChatDrag.endIfOwned(chatId);
	};

	readonly moveToBoundary = (row: SidebarVirtualChatRow, boundary: 'start' | 'end'): void => {
		if (!this.reorderEnabled) return;
		this.#persistReorderRequest(
			this.options.reorder.moveToBoundary({ list: row.list, chatId: row.chat.id, boundary }),
		);
	};

	readonly moveAdjacent = (row: SidebarVirtualChatRow, offset: -1 | 1): void => {
		if (!this.reorderEnabled) return;
		this.#persistReorderRequest(
			this.options.reorder.moveAdjacent({ list: row.list, chatId: row.chat.id, offset }),
		);
	};

	readonly #syncSeparatorPixelRatio = (): void => {
		this.#separatorPixelRatio = window.devicePixelRatio || 1;
	};

	#canLongPressSelect(chatId: string): boolean {
		const row = this.#chatRowForId(chatId);
		return (
			this.options.isMobile &&
			!this.options.isMultiSelectMode &&
			this.#draggingChatId === null &&
			this.options.enterMultiSelect !== undefined &&
			!row?.key.startsWith(SIDEBAR_WORKFLOW_RUN_KEY_PREFIX) &&
			row?.contextOnly !== true
		);
	}

	#resolveTouchSource(target: EventTarget | null): SidebarTouchPressSource | null {
		const element = rowElementFromTarget(target);
		const chatId = element?.dataset.sidebarVirtualRow;
		const row = chatId ? this.#chatRowForId(chatId) : null;
		if (!element || !row) return null;
		return { chatId: row.chat.id, reorder: this.#touchReorderSource(element, row) };
	}

	#activateTouchDrag(source: SidebarChatDragData): void {
		this.#clearDragPresentation();
		this.#draggingChatId = source.chatId;
		this.#dragScopeKey = source.reorderScopeKey;
		this.#dragPresentation = captureDragPresentation(this.#sortableRows);
		this.options.reorder.begin(source.list, source.chatId, {
			ids: this.#chatRowForId(source.chatId)?.reorderScopeIds ?? [source.chatId],
		});
	}

	#touchReorderSource(
		element: HTMLElement,
		row: SidebarVirtualChatRow,
	): SidebarChatDragData | null {
		const list = rowListFromElement(element);
		const reorderScopeKey = rowScopeFromElement(element);
		if (!list || !reorderScopeKey || !row.reorderScopeIds.includes(row.chat.id)) return null;
		return getSidebarChatDragData({
			chatId: row.chat.id,
			list,
			reorderScopeKey,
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

	#clearDragPresentation(): void {
		this.#activeDrop = null;
		this.#draggingChatId = null;
		this.#dragScopeKey = null;
		this.#dragPresentation = null;
	}

	#pointDropInstruction(
		source: SidebarChatDragData,
		clientX: number,
		clientY: number,
	): SidebarDropInstruction | null {
		const context = sidebarPointDropContext(
			this.options.viewportRef,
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
		const viewportRef = this.options.viewportRef;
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
		const reorder = this.options.reorder;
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
		if (!request) return;
		this.options.onPersistReorder(request);
	}

	#finishReorder(list: PersistedChatOrderGroup, instruction: SidebarDropInstruction | null): void {
		if (!instruction) {
			this.options.reorder.cancel();
			return;
		}
		this.#applyDropInstruction(instruction);
		this.#persistReorderRequest(this.options.reorder.finish(list));
	}

	#previewDrop(source: unknown, dropTargets: DropTargetRecord[], input: Input): void {
		if (!isSidebarChatDragData(source) || source.instanceId !== this.instanceId) return;
		if (this.#draggingChatId !== source.chatId) return;
		if (!this.reorderEnabled || this.options.reorder.activeChatId !== source.chatId) return;
		this.#applyDropInstruction(this.#desktopDropInstruction(source, dropTargets, input));
	}

	#finishDrop(source: unknown, dropTargets: DropTargetRecord[], input: Input): void {
		if (!isSidebarChatDragData(source) || source.instanceId !== this.instanceId) return;
		if (this.#draggingChatId !== source.chatId) return;
		if (this.reorderEnabled && this.options.reorder.activeChatId === source.chatId) {
			const viewportRef = this.options.viewportRef;
			const accepted = dropTargets.some(
				({ element, isActiveDueToStickiness }) =>
					element === viewportRef && !isActiveDueToStickiness,
			);
			const instruction = accepted
				? this.#desktopDropInstruction(source, dropTargets, input)
				: null;
			this.#finishReorder(source.list, instruction);
		}

		this.#clearDragPresentation();
		setTimeout(() => {
			this.options.workspaceChatDrag.endIfOwned(source.chatId);
		}, 0);
	}

	#scrollSelectionIntoView(): boolean {
		const target = this.#scrollTarget;
		if (!target) return false;
		const viewportRef = this.options.viewportRef;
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
