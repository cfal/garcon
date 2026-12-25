import { tick, untrack } from 'svelte';
import { tabbable } from 'tabbable';
import type { BrowserTabRegistry } from '$lib/browser/tabs/browser-tab-registry.svelte.js';
import type { ChatSessionsStore } from '$lib/chat/sessions/chat-sessions.svelte.js';
import type { FileSessionRegistry } from '$lib/files/sessions/file-session-registry.svelte.js';
import type { NotificationsStore } from '$lib/stores/notifications.svelte.js';
import { createAnimationFrameResizeObserver } from '$lib/utils/animation-frame-resize-observer.js';
import {
	surfaceKind,
	type ActiveSurfaceKind,
	type WorkspaceWindowId,
	type WorkspaceWindowTabState,
} from '$lib/workspace/surface-types.js';
import type { WorkspaceWindowDndController } from '$lib/workspace/window-dnd.svelte.js';
import type { WorkspaceCoordinator } from '$lib/workspace/workspace-coordinator.svelte.js';
import * as m from '$lib/paraglide/messages.js';
import type { WorkspaceWindowTabMeasure } from './workspace-window-add-layout.js';
import type { WorkspaceWindowTitlebarMetrics } from './workspace-window-chrome.js';
import {
	resolveWindowTabPresentation,
	sameTabPresentation,
	sameVisibleTabs,
	type WindowTabLabelMode,
	type WindowTabPresentation,
} from './workspace-window-tab-layout.js';

interface WorkspaceWindowTabStripOptions {
	readonly workspace: Pick<
		WorkspaceCoordinator,
		'layout' | 'closeSurface' | 'isSurfaceCloseBlocked' | 'moveTabToWindow'
	>;
	readonly sessions: Pick<ChatSessionsStore, 'byId'>;
	readonly files: Pick<FileSessionRegistry, 'get'>;
	readonly browserTabs: Pick<BrowserTabRegistry, 'tab' | 'executorLabel'>;
	readonly notifications: Pick<NotificationsStore, 'error'>;
	get windowId(): WorkspaceWindowId;
	get tabs(): WorkspaceWindowTabState;
	get labelFor(): (surfaceId: string) => string;
	get onSelect(): (surfaceId: string) => void;
	get onFocus(): ((surfaceId: string) => void) | undefined;
	get dnd(): WorkspaceWindowDndController;
	get isCurrent(): boolean;
	get titlebarMetrics(): WorkspaceWindowTitlebarMetrics;
	get onVisibleChange(): ((ids: readonly string[]) => void) | undefined;
	get readControlsWidth(): () => number;
	get onMeasureChange(): ((measure: WorkspaceWindowTabMeasure | null) => void) | undefined;
	get tabViewport(): HTMLDivElement | null;
	get measurementRail(): HTMLDivElement | null;
}

interface TabMenuTarget {
	surfaceId: string;
	chatId: string | null;
}

export class WorkspaceWindowTabStripState {
	#tabPresentation = $state.raw<WindowTabPresentation | null>(null);
	#lastMeasure = $state.raw<WorkspaceWindowTabMeasure | null>();
	#lastVisibleIds: readonly string[] | undefined;
	#closeFocusReturnTarget: HTMLElement | null = null;
	#singleTabMenuOpen = $state(false);
	#singleTabMenuShouldRestoreTabFocus = true;
	#singleTabMenuTarget: TabMenuTarget | null = null;
	#tabMenuTarget = $state.raw<TabMenuTarget | null>(null);

	readonly displayedSurfaceIds = $derived.by<readonly string[]>(
		() => this.#tabPresentation?.visibleIds ?? this.options.tabs.order,
	);
	readonly labelMode = $derived.by(() => this.#tabPresentation?.labelMode ?? 'full');
	readonly singleTabMenuSurfaceId = $derived.by<string | null>(() => {
		const [surfaceId] = this.options.tabs.order;
		return this.options.tabs.order.length === 1 && surfaceId && this.hasContextMenu(surfaceId)
			? surfaceId
			: null;
	});
	readonly #focusKey = $derived.by(
		() => [this.displayedSurfaceIds, this.singleTabMenuSurfaceId] as const,
	);
	readonly #measurementKey = $derived.by(() =>
		JSON.stringify([
			this.options.tabs.order.map((id) => [id, this.options.labelFor(id)]),
			this.options.titlebarMetrics.controlSizePx,
		]),
	);

	constructor(private readonly options: WorkspaceWindowTabStripOptions) {}

	get singleTabMenuOpen(): boolean {
		return this.#singleTabMenuOpen;
	}

	get tabMenuSurfaceId(): string | null {
		return this.#tabMenuTarget?.surfaceId ?? null;
	}

	watch(): void {
		$effect.pre(() => this.restoreFocusAfterVisibleTabsChange());
		$effect(() => this.observeMeasurements());
		$effect(() => this.remeasureSelectedTab());
		$effect(() => this.publishMeasurement());
		$effect(() => this.publishVisibleTabs());
		$effect(() => this.closeStaleMenus());
	}

	private restoreFocusAfterVisibleTabsChange(): void {
		void this.#focusKey;
		const viewport = untrack(() => this.options.tabViewport);
		const focusedElement = document.activeElement;
		if (focusedElement instanceof HTMLElement && viewport?.contains(focusedElement)) {
			void this.restoreTabStripFocus(focusedElement);
		}
	}

	private closeStaleMenus(): void {
		const displayedSurfaceIds = this.displayedSurfaceIds;
		const menuSurfaceId = this.singleTabMenuSurfaceId;
		if (!menuSurfaceId) this.#singleTabMenuOpen = false;
		if (
			this.#singleTabMenuOpen &&
			this.#singleTabMenuTarget &&
			!this.isMenuTargetCurrent(this.#singleTabMenuTarget)
		) {
			this.#singleTabMenuShouldRestoreTabFocus = false;
			this.#singleTabMenuOpen = false;
		}
		if (
			this.#tabMenuTarget &&
			(menuSurfaceId !== null ||
				!displayedSurfaceIds.includes(this.#tabMenuTarget.surfaceId) ||
				!this.isMenuTargetCurrent(this.#tabMenuTarget))
		) {
			this.#tabMenuTarget = null;
		}
	}

	private observeMeasurements(): (() => void) | undefined {
		const measurementKey = this.#measurementKey;
		const viewport = this.options.tabViewport;
		const rail = this.options.measurementRail;
		if (!viewport || !rail || typeof ResizeObserver === 'undefined') return;
		const recompute = () => {
			if (measurementKey === this.#measurementKey) this.recomputeVisibleTabs();
		};
		const observer = createAnimationFrameResizeObserver(recompute);
		observer.observe(viewport);
		observer.observe(rail);
		for (const item of rail.querySelectorAll<HTMLElement>('[data-window-tab-measure-id]')) {
			observer.observe(item);
		}
		queueMicrotask(recompute);
		return () => observer.disconnect();
	}

	private remeasureSelectedTab(): void {
		const activeId = this.options.tabs.activeId;
		if (typeof ResizeObserver === 'undefined') return;
		untrack(() =>
			queueMicrotask(() => {
				if (activeId === this.options.tabs.activeId) this.recomputeVisibleTabs();
			}),
		);
	}

	private publishMeasurement(): (() => void) | undefined {
		const measure = this.#lastMeasure;
		const publish = this.options.onMeasureChange;
		if (measure === undefined || !publish) return;
		const frame = requestAnimationFrame(() => publish(measure));
		return () => cancelAnimationFrame(frame);
	}

	private publishVisibleTabs(): void {
		const ids = this.displayedSurfaceIds;
		if (this.#lastVisibleIds && sameVisibleTabs(this.#lastVisibleIds, ids)) return;
		this.#lastVisibleIds = ids;
		untrack(() => this.options.onVisibleChange?.(ids));
	}

	private captureMenuTarget(surfaceId: string): TabMenuTarget {
		const surface = this.options.workspace.layout.surface(surfaceId);
		return { surfaceId, chatId: surface?.type === 'chat' ? surface.chatId : null };
	}

	private isMenuTargetCurrent(target: TabMenuTarget): boolean {
		const surface = this.options.workspace.layout.surface(target.surfaceId);
		return Boolean(
			surface &&
			this.options.tabs.order.includes(target.surfaceId) &&
			(surface.type === 'chat' ? surface.chatId : null) === target.chatId,
		);
	}

	setTabMenuOpen(surfaceId: string, open: boolean): void {
		if (open) this.#tabMenuTarget = this.captureMenuTarget(surfaceId);
		else if (this.#tabMenuTarget?.surfaceId === surfaceId) this.#tabMenuTarget = null;
	}

	kindForSurface(surfaceId: string): ActiveSurfaceKind {
		const surface = this.options.workspace.layout.surface(surfaceId);
		return surface ? surfaceKind(surface) : 'file';
	}

	labelModeFor(surfaceId: string): WindowTabLabelMode {
		if (this.#tabPresentation?.labelMode !== 'active-title')
			return this.#tabPresentation?.labelMode ?? 'full';
		return surfaceId === this.#tabPresentation.activeTitleId ? 'truncated' : 'icon-only';
	}

	tooltipFor(surfaceId: string): string {
		const label = this.options.labelFor(surfaceId);
		const surface = this.options.workspace.layout.surface(surfaceId);
		if (surface?.type === 'file') {
			return this.options.files.get(surface.fileSessionId)?.fullPath ?? label;
		}
		if (surface?.type === 'browser') {
			const url = this.options.browserTabs.tab(surface)?.url;
			const host = this.options.browserTabs.executorLabel(surface.executorId);
			return url ? `${label}\n${url}\n${host}` : `${label}\n${host}`;
		}
		if (surface?.type !== 'chat' || !surface.chatId) return label;
		const projectPath = this.options.sessions.byId[surface.chatId]?.projectPath;
		if (!projectPath) return label;
		return `${label}\n${projectPath}\n${surface.chatId}`;
	}

	canDrag(surfaceId: string): boolean {
		const surface = this.options.workspace.layout.surface(surfaceId);
		if (!surface || surface.type === 'terminal-launcher') return false;
		return surface.type !== 'chat' || Boolean(surface.chatId);
	}

	hasContextMenu(surfaceId: string): boolean {
		const surface = this.options.workspace.layout.surface(surfaceId);
		return Boolean(surface && surface.type !== 'terminal-launcher');
	}

	supportsInlineClose(surfaceId: string): boolean {
		const surface = this.options.workspace.layout.surface(surfaceId);
		return Boolean(surface && surface.type !== 'terminal-launcher');
	}

	isCloseBlocked(surfaceId: string): boolean {
		return this.options.workspace.isSurfaceCloseBlocked(surfaceId);
	}

	private recomputeVisibleTabs(): void {
		const tabViewport = this.options.tabViewport;
		const measurementRail = this.options.measurementRail;
		if (!tabViewport || !measurementRail) return;
		const widths = new Map<string, number>();
		for (const item of measurementRail.querySelectorAll<HTMLElement>(
			'[data-window-tab-measure-id]',
		)) {
			const surfaceId = item.dataset.windowTabMeasureId;
			if (surfaceId) widths.set(surfaceId, item.getBoundingClientRect().width);
		}
		const viewportWidth = tabViewport.clientWidth;
		const measuredGap = Number.parseFloat(getComputedStyle(measurementRail).columnGap);
		const tabGap = Number.isFinite(measuredGap) ? measuredGap : 2;
		const tabs = this.options.tabs;
		const hasCompleteMeasurements = tabs.order.every((surfaceId) => widths.has(surfaceId));
		const measure = hasCompleteMeasurements
			? {
					naturalWidth: tabs.order.reduce(
						(sum, surfaceId, index) =>
							sum + (widths.get(surfaceId) ?? 0) + (index > 0 ? tabGap : 0),
						0,
					),
					viewportWidth,
					controlsWidth: this.options.readControlsWidth(),
				}
			: null;
		if (
			this.#lastMeasure === undefined ||
			measure?.naturalWidth !== this.#lastMeasure?.naturalWidth ||
			measure?.viewportWidth !== this.#lastMeasure?.viewportWidth ||
			measure?.controlsWidth !== this.#lastMeasure?.controlsWidth
		) {
			this.#lastMeasure = measure;
		}
		const nextPresentation = resolveWindowTabPresentation({
			order: tabs.order,
			activeId: tabs.activeId,
			activeTitleId: this.kindForSurface(tabs.activeId) === 'chat' ? tabs.activeId : null,
			availableWidth: viewportWidth,
			widths,
			gap: tabGap,
			iconWidth: this.options.titlebarMetrics.controlSizePx,
			trailingReservedWidths: new Map(
				tabs.order.flatMap((surfaceId) =>
					this.supportsInlineClose(surfaceId)
						? [[surfaceId, this.options.titlebarMetrics.inlineCloseReservedWidthPx] as const]
						: [],
				),
			),
		});
		if (!sameTabPresentation(this.#tabPresentation, nextPresentation))
			this.#tabPresentation = nextPresentation;
	}

	private notifyFailure(error: unknown): void {
		this.options.notifications.error(
			error instanceof Error ? error.message : m.workspace_open_failed(),
		);
	}

	handleKeydown(event: KeyboardEvent, surfaceId: string): void {
		if (this.#singleTabMenuOpen && event.key === 'Tab') {
			void this.handleSingleTabMenuKeydown(event);
			return;
		}
		const buttons = Array.from(
			this.options.tabViewport?.querySelectorAll<HTMLButtonElement>('[role="tab"]') ?? [],
		);
		const index = buttons.indexOf(event.currentTarget as HTMLButtonElement);
		if (index < 0 || buttons.length === 0) return;
		let nextIndex: number;
		if (event.key === 'ArrowLeft') nextIndex = (index - 1 + buttons.length) % buttons.length;
		else if (event.key === 'ArrowRight') nextIndex = (index + 1) % buttons.length;
		else if (event.key === 'Home') nextIndex = 0;
		else if (event.key === 'End') nextIndex = buttons.length - 1;
		else if (event.key === 'Enter' || event.key === ' ') {
			event.preventDefault();
			this.options.onSelect(surfaceId);
			return;
		} else if (event.key === 'Delete' && this.supportsInlineClose(surfaceId)) {
			event.preventDefault();
			if (!this.options.workspace.isSurfaceCloseBlocked(surfaceId)) {
				void this.closeTab(surfaceId, event.currentTarget as HTMLButtonElement);
			}
			return;
		} else return;
		event.preventDefault();
		buttons[nextIndex]?.focus();
	}

	startTabDrag(event: DragEvent, surfaceId: string): void {
		const sourceIndex = this.options.tabs.order.indexOf(surfaceId);
		if (sourceIndex >= 0)
			this.options.dnd.beginSurfaceTabDrag(surfaceId, this.options.windowId, sourceIndex, event);
	}

	previewTabDrop(surfaceId: string, event: DragEvent): void {
		this.options.dnd.handleTabDragOver(this.options.windowId, surfaceId, event);
	}

	previewTabListDrop(event: DragEvent): void {
		this.options.dnd.handleTabListDragOver(this.options.windowId, event);
	}

	endTabDrag(): void {
		this.options.dnd.endDrag();
	}

	async commitTabDrop(referenceSurfaceId: string | null, event: DragEvent): Promise<void> {
		const commit = this.options.dnd.handleTabDrop(this.options.windowId, referenceSurfaceId, event);
		if (!commit || commit.payload.kind !== 'surface-tab' || commit.target.kind !== 'tab') return;
		try {
			await this.options.workspace.moveTabToWindow(
				commit.payload.surfaceId,
				commit.target.windowId,
				commit.target.index,
			);
		} catch (error) {
			this.notifyFailure(error);
		}
	}

	tabDropPosition(surfaceId: string): 'before' | 'after' | null {
		const target = this.options.dnd.activeTarget;
		if (target?.kind !== 'tab' || target.windowId !== this.options.windowId) return null;
		return target.referenceSurfaceId === surfaceId ? target.position : null;
	}

	pressTab(event: PointerEvent, surfaceId: string): void {
		if (this.isInlineCloseTarget(event.target, surfaceId)) {
			event.preventDefault();
			event.stopPropagation();
			this.rememberCloseFocusReturnTarget(document.activeElement);
			return;
		}
		this.options.onFocus?.(surfaceId);
	}

	clickTab(event: MouseEvent, surfaceId: string): void {
		if (!this.isInlineCloseTarget(event.target, surfaceId)) {
			this.options.onSelect(surfaceId);
			return;
		}
		event.stopPropagation();
		if (!this.options.workspace.isSurfaceCloseBlocked(surfaceId)) {
			void this.closeTab(surfaceId, event.currentTarget as HTMLButtonElement);
		}
	}

	focusTab(event: FocusEvent, surfaceId: string): void {
		this.rememberCloseFocusReturnTarget(event.relatedTarget);
		this.options.onFocus?.(surfaceId);
	}

	private rememberCloseFocusReturnTarget(target: EventTarget | null): void {
		if (target instanceof HTMLElement && !target.closest('[data-workspace-window-tab-close]')) {
			this.#closeFocusReturnTarget = target;
		}
	}

	private isInlineCloseTarget(target: EventTarget | null, surfaceId: string): boolean {
		return (
			target instanceof Element &&
			target.closest<HTMLElement>('[data-workspace-window-tab-close]')?.dataset
				.workspaceWindowTabClose === surfaceId
		);
	}

	private restoreFocusAfterClose(
		trigger: HTMLButtonElement,
		returnTarget: HTMLElement | null,
	): void {
		if (trigger.isConnected) return;
		if (document.activeElement !== trigger && document.activeElement !== document.body) return;
		if (returnTarget?.isConnected) {
			returnTarget.focus();
			return;
		}
		if (!this.options.isCurrent) return;
		this.focusSelectedTab();
	}

	private async closeTab(surfaceId: string, trigger: HTMLButtonElement): Promise<void> {
		const returnTarget = this.#closeFocusReturnTarget;
		try {
			await this.options.workspace.closeSurface(surfaceId);
		} catch (error) {
			this.notifyFailure(error);
		} finally {
			await tick();
			this.restoreFocusAfterClose(trigger, returnTarget);
		}
	}

	private focusSelectedTab(): void {
		this.options.tabViewport
			?.querySelector<HTMLButtonElement>('[role="tab"][aria-selected="true"]')
			?.focus();
	}

	private async restoreTabStripFocus(previouslyFocused: HTMLElement): Promise<void> {
		await tick();
		if (previouslyFocused.isConnected || document.activeElement !== document.body) return;
		this.focusSelectedTab();
	}

	interactOutsideSingleTabMenu(event: PointerEvent): void {
		if (
			event.target instanceof Element &&
			event.target.closest('[data-slot="context-menu-sub-content"]')
		) {
			return;
		}
		this.#singleTabMenuShouldRestoreTabFocus = false;
	}

	setSingleTabMenuOpen(open: boolean): void {
		if (!open) {
			this.#singleTabMenuOpen = false;
			return;
		}
		const surfaceId = this.singleTabMenuSurfaceId;
		if (!surfaceId) return;
		this.#singleTabMenuTarget = this.captureMenuTarget(surfaceId);
		this.#singleTabMenuShouldRestoreTabFocus = true;
		this.#singleTabMenuOpen = true;
	}

	restoreSingleTabMenuFocus(event: Event): void {
		event.preventDefault();
		if (!this.#singleTabMenuShouldRestoreTabFocus) return;
		queueMicrotask(() => {
			const activeElement = document.activeElement;
			if (
				activeElement instanceof Element &&
				activeElement.closest('[data-slot="dialog-content"]')
			) {
				return;
			}
			this.focusSelectedTab();
		});
	}

	async handleSingleTabMenuKeydown(event: KeyboardEvent): Promise<void> {
		if (event.key !== 'Tab') return;
		const selectedTab = this.options.tabViewport?.querySelector<HTMLButtonElement>(
			'[role="tab"][aria-selected="true"]',
		);
		if (!selectedTab) return;
		const tabStops = tabbable(document.body);
		const selectedTabIndex = tabStops.indexOf(selectedTab);
		if (selectedTabIndex < 0) return;
		const targetIndex = selectedTabIndex + (event.shiftKey ? -1 : 1);
		const focusTarget = tabStops[targetIndex];
		if (!focusTarget) return;

		event.preventDefault();
		this.#singleTabMenuShouldRestoreTabFocus = false;
		this.#singleTabMenuOpen = false;
		await tick();
		focusTarget.focus();
	}
}
