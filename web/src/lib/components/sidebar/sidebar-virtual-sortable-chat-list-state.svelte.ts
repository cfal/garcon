import type { Attachment } from 'svelte/attachments';
import type { AppShellStore } from '$lib/stores/app-shell.svelte.js';
import type { SidebarTouchDragSource } from './sidebar-touch-press-controller.js';
import type { ChatListDock } from '$lib/layout/desktop-layout.js';
import type { SidebarRowActions } from './sidebar-row-actions.js';
import type { NewChatProjectTarget } from '$lib/chat/new-chat/new-chat-seed';
import { onDestroy, onMount, untrack } from 'svelte';
import * as m from '$lib/paraglide/messages.js';
import {
	CHAT_ROW_SEPARATOR_SLOT_HEIGHT,
	computeSidebarSeparatorItems,
	sidebarDisplayRows,
	SIDEBAR_WORKFLOW_RUN_KEY_PREFIX,
	type SidebarVirtualChatRow,
	type SidebarVirtualRow,
} from '../../sidebar/display/sidebar-virtual-chat-list';
import {
	mountedElementForScrollTarget as domMountedElementForScrollTarget,
	sidebarScrollTargetForChat,
} from './sidebar-chat-list-dom';
import type { SidebarDisplayOptions } from '../../sidebar/display/sidebar-display-options';
import type { SidebarWorkflowControls } from '../../sidebar/display/sidebar-workflow-controls';
import { hidesIdleDelegatedChats } from '$lib/sidebar/display/sidebar-idle-delegated-chats';
import {
	SidebarOrderController,
	type SidebarChatReorderRequest,
} from '$lib/sidebar/display/sidebar-order-controller.svelte';
import { clamp } from '$lib/utils/clamp';
import {
	sortableRow,
	buildSidebarDragLayout,
	foldDraggedBranch,
	foldScrollCompensationPadding,
	projectSidebarDrag,
	sidebarDragRowDisplacement,
} from './sidebar-drag-projection';
import { SidebarDragAutoScroller } from './sidebar-drag-auto-scroll';
import type { PersistedChatOrderGroup } from '$shared/chat-order-contracts';
import type { WorkspaceSplitAdmissions } from '$lib/workspace/window-geometry-policy.js';
import { SidebarVirtualChatListController } from './SidebarVirtualChatListController.js';
import { SidebarWorkspaceChatDragBridge } from './sidebar-workspace-chat-drag-bridge.js';
import { SidebarTouchPressController } from './sidebar-touch-press-controller.js';
import {
	bindSidebarDesktopReorder,
	type SidebarDragPointer,
} from './sidebar-desktop-reorder-controller.js';
import { clearPendingComposerFocus } from '$lib/components/layout/preserve-composer-focus.js';

export interface SidebarVirtualSortableChatListProps {
	actions: SidebarRowActions;
	rows: SidebarVirtualRow[];
	dockSide?: ChatListDock;
	scrollContainerRef?: HTMLElement | null;
	onDraggingChange?: (dragging: boolean) => void;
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
	draggingChatId = $state<string | null>(null);
	#armedScope = $state.raw<{ list: PersistedChatOrderGroup; reorderScopeKey: string } | null>(null);
	#touchMoved = $state(false);
	#sizer = $state<HTMLElement>();
	#grabY = 0;
	#pointer: SidebarDragPointer | null = null;
	sample = $state.raw({
		contentY: 0,
		grabY: 0,
		insideViewport: false,
		viewportTop: 0,
		viewportBottom: 0,
	});
	#separatorPixelRatio = $state(1);
	#pendingRecenter = $state<string | null>(null);
	#bottomPadding = $derived(this.props.isMobile ? mobileBottomPadding : desktopBottomPadding);
	dragEnabled = $derived(!this.props.isMultiSelectMode);
	readonly #manualDragEnabled = $derived(
		this.dragEnabled && this.props.displayOptions.sortMode === 'manual',
	);
	readonly reorderEnabled = $derived(this.#manualDragEnabled && !this.props.reorder.busy);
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
	readonly delegatedMoveBoundaryLabels = $derived(
		hidesIdleDelegatedChats(this.props.displayOptions)
			? filteredMoveBoundaryLabels()
			: this.moveBoundaryLabels,
	);
	readonly #sourceIndex = $derived(
		this.draggingChatId
			? this.props.rows.findIndex((row) => sortableRow(row)?.chat.id === this.draggingChatId)
			: -1,
	);
	readonly #sourceRow = $derived(
		this.#sourceIndex >= 0 ? sortableRow(this.props.rows[this.#sourceIndex]) : null,
	);
	readonly #sourceEligible = $derived(Boolean(this.#sourceRow && this.#eligible(this.#sourceRow)));
	readonly isReordering = $derived(
		!!this.draggingChatId &&
			this.props.reorder.activeChatId === this.draggingChatId &&
			(!this.props.isMobile || this.#touchMoved),
	);
	readonly #sizing = $derived({
		chatItemLayout: this.props.displayOptions.chatItemLayout,
		showProjectPath: this.props.displayOptions.showProjectPath,
		chatFontScale: this.props.displayOptions.chatFontScale,
		uiScale: this.props.displayOptions.uiScale ?? 1,
		densityScale: this.props.displayOptions.densityScale ?? 1,
	});
	readonly folded = $derived(
		this.isReordering && this.draggingChatId
			? foldDraggedBranch(this.props.rows, this.draggingChatId)
			: null,
	);
	readonly #effectiveRows = $derived(this.folded?.rows ?? this.props.rows);
	readonly layout = $derived(
		this.isReordering && this.draggingChatId
			? buildSidebarDragLayout(this.#effectiveRows, this.draggingChatId, {
					...this.#sizing,
					includeWorkflowRuns: this.props.workflowControls !== undefined,
				})
			: null,
	);
	readonly #projection = $derived(projectSidebarDrag(this.layout, this.sample));
	readonly slot = $derived(this.#projection.slot);
	readonly #slotSourceIndex = $derived(this.slot ? this.layout?.source.startIndex : undefined);
	readonly cue = $derived(this.#projection.offscreenCue);
	readonly animate = $derived(this.isReordering && !this.props.reorder.hasPendingMove);
	readonly motion = 'transition-[translate] duration-150 motion-reduce:transition-none';
	#separatorLineHeight = $derived(1 / Math.max(this.#separatorPixelRatio, 1));
	readonly #virtual = new SidebarVirtualChatListController();
	virtualSnapshot = $derived(this.#virtual.snapshot);
	#virtualItems = $derived(
		this.#virtual.items(this.virtualSnapshot, this.#effectiveRows, this.#sourceIndex),
	);
	readonly #displayRows = $derived(
		sidebarDisplayRows(this.#effectiveRows, this.props.displayOptions.chatItemLayout),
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
	#foldCompensation = $state(0);
	totalHeight = $derived(
		this.virtualSnapshot.sizerSize + this.#bottomPadding + this.#foldCompensation,
	);
	readonly renderedIndexes = $derived(
		new Map<string | number, number>(
			this.renderedItems.map(({ row, virtualItem }) => [row.key, virtualItem.index]),
		),
	);
	separatorItems = $derived(
		this.props.displayOptions.chatItemLayout === 'single-line'
			? []
			: computeSidebarSeparatorItems(
					this.renderedItems
						.filter(({ virtualItem }) => virtualItem.index !== this.#slotSourceIndex)
						.map(({ virtualItem }) => virtualItem),
					this.#displayRows,
					this.#separatorLineHeight,
					this.#separatorPixelRatio,
				),
	);
	readonly selectedRunIndex = $derived(
		this.#effectiveRows.findIndex((row) => row.type === 'workflow-run' && row.selected),
	);
	readonly #selectedTarget = $derived(
		this.selectedRunIndex >= 0
			? {
					index: this.selectedRunIndex,
					workflowKey: this.#effectiveRows[this.selectedRunIndex].key,
				}
			: this.props.selectedChatId
				? sidebarScrollTargetForChat(this.#effectiveRows, this.props.selectedChatId, 'nearest')
				: null,
	);
	readonly highlightedIndex = $derived(
		this.props.isMultiSelectMode ? undefined : this.#selectedTarget?.index,
	);
	selectedBackgroundItem = $derived.by(() => {
		if (this.highlightedIndex === this.#slotSourceIndex || this.highlightedIndex === undefined)
			return null;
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

	readonly sourceDisplayRow = $derived.by(() => {
		const row = this.layout ? this.#displayRows[this.layout.source.startIndex] : null;
		return row?.type === 'chat' || row?.type === 'workflow-run' ? row : null;
	});
	#hadFolded = false;
	#hadPendingMove = false;
	readonly #desktopViewport = $derived(this.props.isMobile ? null : this.props.viewportRef);

	readonly #dropContainer = $derived(this.props.scrollContainerRef ?? this.#desktopViewport);
	readonly #autoScroll = new SidebarDragAutoScroller({
		viewport: () => this.props.viewportRef,
		scrollBy: (delta) => this.#virtual.scrollBy(delta),
		maxScrollTop: () => this.#maxScrollTop(),
	});
	readonly #touchPress = new SidebarTouchPressController({
		canReorder: () => this.props.isMobile && this.reorderEnabled && this.draggingChatId === null,
		canSelect: (chatId) => {
			const row = this.#chatRowForId(chatId);
			return (
				row !== null &&
				this.props.isMobile &&
				!this.props.isMultiSelectMode &&
				this.draggingChatId === null &&
				this.props.actions.onEnterMultiSelect !== undefined &&
				!row.key.startsWith(SIDEBAR_WORKFLOW_RUN_KEY_PREFIX) &&
				row.contextOnly !== true
			);
		},
		onSelect: (chatId) => this.props.actions.onEnterMultiSelect?.(chatId),
		viewport: () => this.props.viewportRef,
		resolveSource: (target) => {
			const element = rowElementFromTarget(target);
			const chatId = element?.dataset.sidebarVirtualRow;
			const row = chatId ? this.#chatRowForId(chatId) : null;
			if (!element || !row) return null;
			return { chatId: row.chat.id, list: this.#eligible(row) ? row.list : null };
		},
		onActivate: (source, x, y) => this.#activateTouchDrag(source, x, y),
		onDragMoveStarted: (_, startY) => {
			this.#touchMoved = true;
			if (this.layout && this.#sizer)
				this.#grabY = clamp(
					startY - this.#sizer.getBoundingClientRect().top - this.layout.source.top,
					0,
					this.layout.source.height,
				);
		},
		onMove: (_, x, y) => {
			this.#pointer = { x, y, live: true };
			this.#updateProjection();
		},
		onFinish: (source, x, y) => {
			this.#pointer = { x, y, live: true };
			this.#updateProjection();
			this.#finishReorder(source.list);
		},
		onCancel: () => {
			this.props.reorder.cancel();
			this.#clearDragPresentation();
		},
	});

	readonly touchAttachment = this.#touchPress.attach;
	readonly sizerAttachment: Attachment<HTMLElement> = (element) => {
		this.#sizer = element;
		const cleanup = this.#virtual.sizer(element);
		return () => {
			cleanup?.();
			this.#sizer = undefined;
		};
	};
	#activateTouchDrag(source: SidebarTouchDragSource, x: number, y: number) {
		clearPendingComposerFocus();
		this.#clearDragPresentation();
		this.draggingChatId = source.chatId;
		this.#pointer = { x, y, live: true };
		const row = this.#chatRowForId(source.chatId);
		if (row && row.list === source.list) this.#beginReorder(row, x, y);
		else this.#cancelReorder();
	}
	constructor(
		private readonly options: {
			readonly appShell: Pick<AppShellStore, 'onSidebarRecenterRequested'>;
			readonly workspaceChatDrag: SidebarWorkspaceChatDragBridge;
			get props(): SidebarVirtualSortableChatListProps;
		},
	) {
		this.#trackDrag();
		this.#trackGeometry();
		this.#trackViewport();
		onMount(() =>
			this.options.appShell.onSidebarRecenterRequested(() => {
				const chatId = this.props.selectedChatId;
				this.#pendingRecenter = chatId && !this.#scrollSelectionIntoView() ? chatId : null;
			}),
		);

		onMount(() => {
			this.#syncSeparatorPixelRatio();
			window.addEventListener('resize', this.#syncSeparatorPixelRatio);
			return () => window.removeEventListener('resize', this.#syncSeparatorPixelRatio);
		});

		onDestroy(() => {
			this.props.reorder.cancel();
			this.options.workspaceChatDrag.endIfOwned(this.draggingChatId);
			this.#autoScroll.reset();
			this.props.onDraggingChange?.(false);
			this.#virtual.destroy();
		});
	}
	#trackDrag() {
		$effect(() => {
			this.props.onDraggingChange?.(this.draggingChatId !== null);
		});
		$effect(() => {
			const id = this.draggingChatId;
			if (!id) return;
			const row = this.#sourceRow;
			if (!row) {
				untrack(() => this.#abortDrag(id));
				return;
			}
			if (!this.#armedScope) return;
			if (
				!this.#sourceEligible ||
				!this.#manualDragEnabled ||
				row.list !== this.#armedScope.list ||
				row.reorderScopeKey !== this.#armedScope.reorderScopeKey ||
				this.props.reorder.dragPresentationChanged ||
				(this.props.reorder.activeChatId === id && this.props.reorder.busy)
			) {
				untrack(this.#cancelReorder);
			} else if (this.props.reorder.activeChatId !== id && !this.props.reorder.busy) {
				untrack(() =>
					this.props.reorder.begin(row.list, row.chat.id, { ids: row.reorderScopeIds }),
				);
			}
		});
	}
	#trackGeometry() {
		$effect.pre(() => {
			const isFolded = this.folded !== null;
			if (!isFolded) this.#foldCompensation = 0;
			else
				this.#foldCompensation = Math.max(
					untrack(() => this.#foldCompensation),
					this.#requiredFoldPadding(),
				);
			const hasPendingMove = this.props.reorder.hasPendingMove;
			const geometry = {
				rows: this.#effectiveRows,
				...this.#sizing,
				preserveScrollOffset:
					(!this.#hadFolded && isFolded) || this.#hadPendingMove !== hasPendingMove,
			};
			this.#hadFolded = isFolded;
			this.#hadPendingMove = hasPendingMove;
			untrack(() => this.#virtual.update(geometry));
		});
		$effect(() => {
			const element = this.props.viewportRef;
			if (!element) return;
			const cleanup = this.#virtual.viewport(element);
			const controller = new AbortController();
			const { signal } = controller;
			const activeTouchIds = new Set<number>();
			const targets = new Set<EventTarget>();
			let timer: ReturnType<typeof setTimeout> | undefined;
			let scrolling = false;
			const settle = () => {
				clearTimeout(timer);
				if (activeTouchIds.size || !scrolling) return;
				scrolling = false;
				this.#virtual.setScrollActivity('idle');
			};
			const schedule = () => {
				clearTimeout(timer);
				timer = setTimeout(settle, 150);
			};
			const clearTouches = () => {
				activeTouchIds.clear();
				for (const target of targets) {
					target.removeEventListener('touchend', touchEnd);
					target.removeEventListener('touchcancel', touchEnd);
				}
				targets.clear();
			};
			const touchEnd = (event: Event) => {
				if (!activeTouchIds.size) return;
				for (const touch of Array.from((event as TouchEvent).changedTouches)) {
					activeTouchIds.delete(touch.identifier);
				}
				if (activeTouchIds.size) return;
				clearTouches();
				if (scrolling) schedule();
			};
			const capture = { passive: true, capture: true, signal };
			const watchRelease = (target: EventTarget, capture = false) => {
				target.addEventListener('touchend', touchEnd, { passive: true, capture, signal });
				target.addEventListener('touchcancel', touchEnd, { passive: true, capture, signal });
			};
			watchRelease(window, true);
			element.addEventListener('touchstart', event => {
				for (const touch of Array.from(event.changedTouches)) activeTouchIds.add(touch.identifier);
				const target = event.target;
				if ((target instanceof Node || target instanceof EventTarget) && !targets.has(target)) {
					targets.add(target);
					watchRelease(target);
				}
			}, capture);
			const reset = () => {
				clearTouches();
				settle();
			};
			window.addEventListener('blur', reset, { signal });
			document.addEventListener('visibilitychange', () => {
				if (document.hidden) reset();
			}, { signal });
			element.addEventListener('scroll', () => {
				if (this.isReordering) return;
				scrolling = true;
				this.#virtual.setScrollActivity('coasting');
				schedule();
			}, { passive: true, signal });
			element.addEventListener('scrollend', settle, { signal });
			return () => {
				controller.abort();
				reset();
				cleanup?.();
			};
		});
		$effect(() => {
			if (!this.#pendingRecenter) return;
			if (
				this.#pendingRecenter !== this.props.selectedChatId ||
				(this.props.viewportRef && this.#scrollSelectionIntoView())
			)
				this.#pendingRecenter = null;
		});
	}
	#trackViewport() {
		$effect(() => {
			const viewport = this.#desktopViewport;
			if (!viewport || !this.#dropContainer) return;
			return bindSidebarDesktopReorder(this.#dropContainer, {
				instanceId: this.instanceId,
				canReorder: (chatId) => {
					if (!this.#manualDragEnabled) return false;
					if (chatId === this.draggingChatId) return this.#sourceEligible;
					const row = this.#chatRowForId(chatId);
					return Boolean(row && this.#eligible(row));
				},
				preview: (next) => {
					this.#pointer = next;
					this.#updateProjection();
				},
				finish: (source) => {
					if (source.chatId !== this.draggingChatId) return;
					this.#finishReorder(source.list);
					setTimeout(() => this.options.workspaceChatDrag.endIfOwned(source.chatId), 0);
				},
			});
		});
		$effect(() => {
			const viewport = this.props.viewportRef;
			if (!viewport || !this.layout || this.props.viewportHeight <= 0) {
				this.#autoScroll.stop();
				return;
			}
			const refresh = () => {
				this.#foldCompensation = Math.min(this.#foldCompensation, this.#requiredFoldPadding());
				this.#updateProjection();
			};
			untrack(this.#updateProjection);
			viewport.addEventListener('scroll', refresh, { passive: true });
			return () => viewport.removeEventListener('scroll', refresh);
		});
	}
	private get props(): SidebarVirtualSortableChatListProps {
		return this.options.props;
	}

	displacement(index: number) {
		if (this.layout && this.props.isMobile && index === this.#slotSourceIndex)
			return (
				clamp(
					this.sample.contentY - this.sample.grabY,
					0,
					this.layout.totalContentHeight - this.layout.source.height,
				) - this.layout.source.top
			);
		return sidebarDragRowDisplacement(this.#projection.displacement, index);
	}
	#eligible(row: SidebarVirtualChatRow) {
		return row.reorderScopeIds.length > 1 && row.reorderScopeIds.includes(row.chat.id);
	}
	#abortDrag(id: string) {
		this.options.workspaceChatDrag.endIfOwned(id);
		this.#cancelReorder();
		this.#clearDragPresentation();
	}
	readonly #cancelReorder = () => {
		this.#armedScope = null;
		this.#autoScroll.reset();
		this.props.reorder.cancel();
		this.#touchPress.cancel();
	};
	#beginReorder(row: SidebarVirtualChatRow, x: number, y: number) {
		this.#virtual.setScrollActivity('idle');
		this.#armedScope = { list: row.list, reorderScopeKey: row.reorderScopeKey };
		if (this.props.viewportRef) this.#autoScroll.updatePointer(x, y, true);
		this.props.reorder.begin(row.list, row.chat.id, { ids: row.reorderScopeIds });
	}
	readonly #syncSeparatorPixelRatio = (): void => {
		this.#separatorPixelRatio = window.devicePixelRatio || 1;
	};
	#maxScrollTop() {
		if (this.props.viewportHeight <= 0) return 0;
		return Math.max(
			0,
			this.virtualSnapshot.sizerSize + this.#bottomPadding - this.props.viewportHeight,
		);
	}
	#requiredFoldPadding() {
		if (!this.layout || this.folded === null || !this.props.viewportRef) return 0;
		return foldScrollCompensationPadding({
			scrollTop: this.props.viewportRef.scrollTop,
			viewportHeight: this.props.viewportHeight,
			foldedSizerSize: this.layout.totalContentHeight,
			baseBottomPadding: this.#bottomPadding,
		});
	}
	readonly #updateProjection = () => {
		if (!this.#pointer || !this.layout || !this.props.viewportRef || !this.#sizer) return;
		const { x, y, live } = this.#pointer;
		const bounds = this.props.viewportRef.getBoundingClientRect();
		const insideViewport =
			live &&
			this.props.viewportHeight > 0 &&
			x >= bounds.left &&
			x <= bounds.right &&
			y >= bounds.top &&
			y <= bounds.bottom;
		const top = this.#sizer.getBoundingClientRect().top;
		const contentY = y - top;
		this.sample = {
			contentY,
			grabY: this.#grabY,
			insideViewport,
			viewportTop: bounds.top - top,
			viewportBottom: bounds.bottom - top,
		};
		this.#autoScroll.updatePointer(x, y, insideViewport, bounds);
	};
	#clearDragPresentation() {
		this.#autoScroll.reset();
		this.#pointer = null;
		this.draggingChatId = null;
		this.#armedScope = null;
		this.#touchMoved = false;
	}
	readonly startSidebarDrag = ({
		row,
		clientX,
		clientY,
		rect,
	}: {
		row: SidebarVirtualChatRow;
		clientX: number;
		clientY: number;
		rect: DOMRect;
	}) => {
		if (!this.dragEnabled) return;
		clearPendingComposerFocus();
		this.#touchPress.cancel();
		this.#clearDragPresentation();
		this.draggingChatId = row.chat.id;
		this.#grabY = clamp(clientY - rect.top, 0, rect.height);
		this.#pointer = { x: clientX, y: clientY, live: true };
		if (this.#manualDragEnabled && this.#eligible(row)) this.#beginReorder(row, clientX, clientY);
		if ('run' in row.chat) this.options.workspaceChatDrag.beginRun(row.chat.run.runId);
		else this.options.workspaceChatDrag.begin(row.chat.id);
	};
	readonly cancelUnmountedDragSource = (chatId: string): void => {
		this.#touchPress.sourceUnmounted(chatId);
		if (this.draggingChatId !== chatId || this.#chatRowForId(chatId)) return;
		this.#abortDrag(chatId);
	};
	#persistReorderRequest(request: SidebarChatReorderRequest | null): void {
		if (!request) return;
		this.props.onPersistReorder(request);
	}

	#finishReorder(list: PersistedChatOrderGroup) {
		if (this.#armedScope?.list === list && this.reorderEnabled && this.#projection.instruction)
			this.#persistReorderRequest(this.props.reorder.finish(this.#projection.instruction));
		else this.props.reorder.cancel();
		this.#clearDragPresentation();
	}
	#chatRowForId(chatId: string) {
		for (const row of this.props.rows) {
			const sortable = sortableRow(row);
			if (sortable?.chat.id === chatId) return sortable;
		}
		return null;
	}
	#scrollSelectionIntoView(): boolean {
		const target = this.#selectedTarget;
		if (!target) return false;
		if (this.props.viewportRef) {
			const targetEl = domMountedElementForScrollTarget(this.props.viewportRef, target);
			if (targetEl) {
				const viewportBox = this.props.viewportRef.getBoundingClientRect();
				const targetBox = targetEl.getBoundingClientRect();
				if (targetBox.top >= viewportBox.top && targetBox.bottom <= viewportBox.bottom) return true;
			}
		}
		return untrack(() => this.#virtual.scrollToIndex(target.index)).kind === 'scheduled';
	}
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
}
