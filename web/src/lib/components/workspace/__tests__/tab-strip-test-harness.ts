import { render } from '@testing-library/svelte';
import { tick, type ComponentProps } from 'svelte';
import { vi } from 'vitest';
import { WorkspaceWindowDndController } from '$lib/workspace/window-dnd.svelte.js';
import { windowNodeById } from '$lib/workspace/window-tree.js';
import {
	createWorkspaceLayoutStore,
	reduceWorkspaceLayout,
} from '$lib/workspace/workspace-layout.svelte.js';
import {
	chatViewSurfaceId,
	portableSingletonDescriptor,
	singletonSurfaceId,
	TERMINAL_LAUNCHER_ID,
	type SurfaceDescriptor,
	type WorkspaceLayoutMutation,
	type WorkspaceLayoutSnapshot,
	type WorkspaceWindowId,
	type WorkspaceWindowNode,
} from '$lib/workspace/surface-types.js';
import type { WorkspaceCoordinator } from '$lib/workspace/workspace-coordinator.svelte.js';
import type { NotificationsStore } from '$lib/stores/notifications.svelte';
import type { WorkspaceWindowTabMeasure } from '../workspace-window-add-layout.js';
import {
	DEFAULT_WORKSPACE_WINDOW_TITLEBAR_METRICS,
	type WorkspaceWindowTitlebarMetrics,
} from '../workspace-window-chrome.js';
import { resolveUnmeasuredWorkspaceSplit } from '$lib/workspace/__tests__/workspace-geometry-test-fixtures.js';
import { ResizeObserverHarness } from '$lib/components/shared/__tests__/resize-observer-harness.js';
import Host from './WorkspaceWindowTabStripHost.svelte';

export const CHAT_SURFACE_ID = chatViewSurfaceId('window-main');
export const GIT_SURFACE_ID = singletonSurfaceId('git');

export const surfaces = {
	chat: {
		id: CHAT_SURFACE_ID,
		type: 'chat',
		chatId: 'chat-a',
	} as const satisfies SurfaceDescriptor,
	git: portableSingletonDescriptor('git'),
	files: portableSingletonDescriptor('files'),
	history: portableSingletonDescriptor('git-history'),
	launcher: {
		id: TERMINAL_LAUNCHER_ID,
		type: 'terminal-launcher',
	} as const satisfies SurfaceDescriptor,
};

const defaultLabels = new Map<string, string>([
	[CHAT_SURFACE_ID, 'Chat'],
	[GIT_SURFACE_ID, 'Git'],
	[surfaces.files.id, 'Files'],
	[surfaces.history.id, 'History'],
	[TERMINAL_LAUNCHER_ID, 'Launcher'],
]);

export const EVEN_WIDTHS: ReadonlyMap<string, number> = new Map(
	Object.values(surfaces).map((surface) => [surface.id, 100] as const),
);

type TabMenuCoordinator = Pick<
	WorkspaceCoordinator,
	| 'moveTabToWindow'
	| 'moveTabToNewWindow'
	| 'resolveSplitAdmission'
	| 'isOtherTabsCloseBlocked'
	| 'isOtherWindowsCloseBlocked'
	| 'closeOtherTabs'
	| 'closeOtherWindows'
	| 'currentWindowId'
>;

interface StripCoordinator
	extends
		Pick<WorkspaceCoordinator, 'layout' | 'closeSurface' | 'isSurfaceCloseBlocked'>,
		Partial<Pick<WorkspaceCoordinator, 'moveTabToWindow'>> {}

type WorkspaceDouble = TabMenuCoordinator & StripCoordinator;

interface StripWindow {
	readonly id: WorkspaceWindowId;
	readonly order: readonly string[];
	readonly activeId?: string;
}

interface HarnessOptions {
	readonly catalog?: readonly SurfaceDescriptor[];
	readonly viewportWidth?: number;
	readonly tabWidths?: ReadonlyMap<string, number>;
}

interface MountOptions {
	readonly isCurrent?: boolean;
	readonly hiddenSurfaceIds?: readonly string[];
	readonly readControlsWidth?: () => number;
	readonly titlebarMetrics?: WorkspaceWindowTitlebarMetrics;
}

interface MountedStrip {
	readonly windowId: WorkspaceWindowId;
	readonly container: HTMLElement;
	tab(label: string): HTMLElement;
	tabs(): HTMLElement[];
	get tablist(): HTMLElement;
	resize(viewportWidth: number): Promise<void>;
}

interface TabStripHarness {
	readonly layout: ReturnType<typeof createWorkspaceLayoutStore>;
	readonly workspace: WorkspaceDouble;
	readonly notifications: Pick<NotificationsStore, 'error'>;
	readonly dnd: WorkspaceWindowDndController;
	readonly onSelect: ReturnType<typeof vi.fn<(surfaceId: string) => void>>;
	readonly onFocus: ReturnType<typeof vi.fn<(surfaceId: string) => void>>;
	readonly onVisibleChange: ReturnType<typeof vi.fn<(ids: readonly string[]) => void>>;
	readonly onMeasureChange: ReturnType<
		typeof vi.fn<(measure: WorkspaceWindowTabMeasure | null) => void>
	>;
	readonly blocked: Set<string>;
	setTabWidths(widths: ReadonlyMap<string, number>): void;
	setViewportWidth(width: number): void;
	mount(windowId: WorkspaceWindowId, options?: MountOptions): MountedStrip;
	rename(surfaceId: string, label: string): Promise<void>;
	relayout(...mutations: WorkspaceLayoutMutation[]): Promise<void>;
	setTitlebarMetrics(
		windowId: WorkspaceWindowId,
		titlebarMetrics: WorkspaceWindowTitlebarMetrics,
	): Promise<void>;
}

type StripWindows = readonly [StripWindow] | readonly [StripWindow, StripWindow];

const nativeBoundingClientRect = Element.prototype.getBoundingClientRect;
const nativeClientWidth = Object.getOwnPropertyDescriptor(
	HTMLElement.prototype,
	'clientWidth',
)?.get;

function tabsOf(workspaceWindow: StripWindow): WorkspaceWindowNode['tabs'] {
	const activeId = workspaceWindow.activeId ?? workspaceWindow.order[0] ?? '';
	return {
		order: workspaceWindow.order,
		activeId,
		mru: [activeId, ...workspaceWindow.order.filter((id) => id !== activeId)],
	};
}

function snapshotFor(
	windows: StripWindows,
	catalog: readonly SurfaceDescriptor[],
): WorkspaceLayoutSnapshot {
	const node = (workspaceWindow: StripWindow): WorkspaceWindowNode => ({
		type: 'window',
		id: workspaceWindow.id,
		tabs: tabsOf(workspaceWindow),
	});
	const placed = new Set(windows.flatMap((workspaceWindow) => workspaceWindow.order));
	return {
		desktopRoot: windows[1]
			? {
					type: 'partition',
					id: 'partition-main',
					direction: 'horizontal',
					ratio: 0.62,
					children: [node(windows[0]), node(windows[1])],
				}
			: node(windows[0]),
		surfaces: Object.fromEntries(
			catalog.filter((surface) => placed.has(surface.id)).map((surface) => [surface.id, surface]),
		),
		fullscreenWindowId: null,
		dialogFileSurfaceId: null,
		mobileActiveSurfaceId: windows[0].order[0] ?? '',
		mobileOnlySurfaceIds: [],
		mobileReturnStack: [],
		unplacedTerminalIds: [],
	};
}

function coordinatorDouble(
	layout: ReturnType<typeof createWorkspaceLayoutStore>,
	currentWindowId: WorkspaceWindowId,
	blocked: Set<string>,
): WorkspaceDouble {
	return {
		layout,
		closeOtherTabs: vi.fn<WorkspaceCoordinator['closeOtherTabs']>().mockResolvedValue(true),
		closeOtherWindows: vi.fn<WorkspaceCoordinator['closeOtherWindows']>().mockResolvedValue(true),
		closeSurface: vi.fn<WorkspaceCoordinator['closeSurface']>().mockResolvedValue(true),
		isOtherTabsCloseBlocked: () => false,
		isOtherWindowsCloseBlocked: () => false,
		isSurfaceCloseBlocked: (surfaceId: string) => blocked.has(surfaceId),
		moveTabToNewWindow: vi
			.fn<WorkspaceCoordinator['moveTabToNewWindow']>()
			.mockResolvedValue(undefined),
		moveTabToWindow: vi.fn<WorkspaceCoordinator['moveTabToWindow']>().mockResolvedValue(undefined),
		resolveSplitAdmission: (targetWindowId, edge, movingSurfaceId) =>
			resolveUnmeasuredWorkspaceSplit(layout.snapshot, { targetWindowId, edge, movingSurfaceId }),
		get currentWindowId(): WorkspaceWindowId {
			return currentWindowId;
		},
	};
}

async function nextFrame(): Promise<void> {
	await new Promise<void>((resolve) => requestAnimationFrame(() => resolve()));
}

function renderHost(
	workspace: StripCoordinator,
	notifications: Pick<NotificationsStore, 'error'>,
	stripProps: ComponentProps<typeof Host>['strip'],
) {
	return render(Host, { workspace, notifications, strip: stripProps });
}

type HostRender = ReturnType<typeof renderHost>;

export function createTabStripHarness(
	windows: StripWindows,
	options: HarnessOptions = {},
): TabStripHarness {
	const layout = createWorkspaceLayoutStore(
		snapshotFor(windows, options.catalog ?? Object.values(surfaces)),
	);
	const blocked = new Set<string>();
	const workspace = coordinatorDouble(layout, windows[0].id, blocked);
	const notifications = {
		error: vi.fn<NotificationsStore['error']>().mockReturnValue('notice'),
	} satisfies Pick<NotificationsStore, 'error'>;
	const dnd = new WorkspaceWindowDndController(layout, resolveUnmeasuredWorkspaceSplit);
	const onSelect = vi.fn<(surfaceId: string) => void>();
	const onFocus = vi.fn<(surfaceId: string) => void>();
	const onVisibleChange = vi.fn<(ids: readonly string[]) => void>();
	const onMeasureChange = vi.fn<(measure: WorkspaceWindowTabMeasure | null) => void>();
	const labels = new Map(defaultLabels);
	const mounted: Array<{ strip: MountedStrip; options: MountOptions; view: HostRender }> = [];

	let viewportWidth = options.viewportWidth ?? 0;
	let tabWidths: ReadonlyMap<string, number> = options.tabWidths ?? new Map();
	vi.spyOn(Element.prototype, 'getBoundingClientRect').mockImplementation(function (
		this: Element,
	): DOMRect {
		const surfaceId = this.getAttribute('data-window-tab-measure-id');
		if (surfaceId && tabWidths.has(surfaceId)) {
			return DOMRect.fromRect({ width: tabWidths.get(surfaceId) });
		}
		return nativeBoundingClientRect.call(this);
	});
	vi.spyOn(HTMLElement.prototype, 'clientWidth', 'get').mockImplementation(function (
		this: HTMLElement,
	): number {
		if (this.hasAttribute('data-workspace-window-tabs')) return viewportWidth;
		return nativeClientWidth?.call(this) ?? 0;
	});

	function stripProps(windowId: WorkspaceWindowId, options: MountOptions) {
		const node = windowNodeById(layout.snapshot.desktopRoot, windowId);
		if (!node) throw new Error(`Unknown strip window ${windowId}`);
		return {
			windowId,
			tabs: node.tabs,
			hiddenSurfaceIds: options.hiddenSurfaceIds ?? [],
			labelFor: (surfaceId: string) => labels.get(surfaceId) ?? surfaceId,
			onSelect,
			onFocus,
			dnd,
			isCurrent: options.isCurrent ?? true,
			titlebarMetrics: options.titlebarMetrics ?? DEFAULT_WORKSPACE_WINDOW_TITLEBAR_METRICS,
			onVisibleChange,
			readControlsWidth: options.readControlsWidth ?? ((): number => 0),
			onMeasureChange,
		};
	}

	async function refresh(): Promise<void> {
		for (const entry of mounted) {
			if (!windowNodeById(layout.snapshot.desktopRoot, entry.strip.windowId)) continue;
			await entry.view.rerender({
				workspace,
				notifications,
				strip: stripProps(entry.strip.windowId, entry.options),
			});
		}
		await tick();
	}

	return {
		layout,
		workspace,
		notifications,
		dnd,
		onSelect,
		onFocus,
		onVisibleChange,
		onMeasureChange,
		blocked,
		setTabWidths(widths) {
			tabWidths = widths;
		},
		setViewportWidth(width) {
			viewportWidth = width;
		},
		mount(windowId, options = {}) {
			const view = renderHost(workspace, notifications, stripProps(windowId, options));
			const { container } = view;
			const tabs = () => Array.from(container.querySelectorAll<HTMLElement>('[role="tab"]'));
			const tab = (label: string): HTMLElement => {
				const match = tabs().find((candidate) => candidate.getAttribute('aria-label') === label);
				if (!match) throw new Error(`No tab labelled ${label} in ${windowId}`);
				return match;
			};
			const strip: MountedStrip = {
				windowId,
				container,
				tab,
				tabs,
				get tablist() {
					const tablist = container.querySelector<HTMLElement>('[role="tablist"]');
					if (!tablist) throw new Error('No tablist');
					return tablist;
				},
				async resize(width) {
					viewportWidth = width;
					ResizeObserverHarness.emit(strip.tablist, width);
					await nextFrame();
					await nextFrame();
				},
			};
			mounted.push({ strip, options, view });
			return strip;
		},
		async rename(surfaceId, label) {
			labels.set(surfaceId, label);
			await refresh();
		},
		async relayout(...mutations) {
			layout.publish(layout.revision, reduceWorkspaceLayout(layout.snapshot, mutations));
			await refresh();
		},
		async setTitlebarMetrics(windowId, titlebarMetrics) {
			const entry = mounted.find((candidate) => candidate.strip.windowId === windowId);
			if (!entry) throw new Error(`No mounted strip for ${windowId}`);
			entry.options = { ...entry.options, titlebarMetrics };
			await refresh();
		},
	};
}
