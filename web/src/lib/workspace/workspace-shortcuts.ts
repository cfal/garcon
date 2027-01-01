import type { AppShellStore } from '$lib/stores/app-shell.svelte.js';
import type { NavigationStore } from '$lib/stores/navigation.js';
import type { WorkspaceCoordinator } from './workspace-coordinator.svelte.js';
import type { TransientLayerRegistry } from './transient-layers.svelte.js';
import type { LocalSettingsStore } from '$lib/stores/local-settings.svelte.js';
import type { FocusOwner, SurfaceDescriptor } from './surface-types.js';
import {
	getEffectiveGlobalShortcut,
	globalShortcutMatchesEvent,
	isComposingShortcutKey,
	type GlobalShortcutId,
} from './global-shortcuts.js';
import { ClipboardShortcutHandler, type ClipboardShortcutPorts } from './clipboard-shortcuts.js';
import {
	closestWorkspaceScrollRegion,
	scrollWorkspaceRegion,
	WORKSPACE_SCROLL_REGION_SELECTOR,
	workspaceScrollRegionRevision,
	workspaceScrollRegionRole,
	type WorkspaceHalfPageDirection,
} from './workspace-scroll-region.js';

export type WorkspaceSurfaceShortcutHandler = (event: KeyboardEvent) => boolean;
export type WorkspaceLocalShortcutOwner = (event: KeyboardEvent) => boolean;
type WorkspaceScrollInteraction = 'focus' | 'pointer' | 'wheel';

export const FILE_SHORTCUT_COMMANDS: readonly (readonly [GlobalShortcutId, string])[] = [
	['file-save', 'file.save'],
	['editor-find', 'editor.find'],
	['editor-replace', 'editor.replace'],
	['editor-go-to-line', 'editor.go-to-line'],
	['editor-go-to-matching-bracket', 'editor.go-to-matching-bracket'],
	['editor-indent', 'editor.indent'],
	['editor-outdent', 'editor.outdent'],
	['editor-toggle-comment', 'editor.toggle-comment'],
	['editor-duplicate-line-up', 'editor.duplicate-line-up'],
	['editor-duplicate-line-down', 'editor.duplicate-line-down'],
	['editor-move-line-up', 'editor.move-line-up'],
	['editor-move-line-down', 'editor.move-line-down'],
	['editor-delete-line', 'editor.delete-line'],
	['file-navigate-back', 'file.navigate-back'],
	['file-navigate-forward', 'file.navigate-forward'],
];

interface ShortcutCommandContext {
	viewId: string;
	surfaceId: string;
}

interface ShortcutCommands {
	execute(id: string, context: ShortcutCommandContext): Promise<boolean>;
	isEnabled(id: string, context: ShortcutCommandContext): boolean;
}

export interface WorkspaceShortcutDeps {
	workspace: Pick<
		WorkspaceCoordinator,
		| 'focusOwner'
		| 'isSurfacePresented'
		| 'focusPreviousTabInFocusedWindow'
		| 'focusNextTabInFocusedWindow'
		| 'cycleWindowFocus'
		| 'toggleWindowFullscreen'
		| 'isMobile'
	> & { layout: Pick<WorkspaceCoordinator['layout'], 'surface'> };
	transients: Pick<
		TransientLayerRegistry,
		'makesMainInert' | 'handleEscape' | 'ownsTopModalTarget' | 'topVisibleKind'
	>;
	appShell: Pick<
		AppShellStore,
		| 'openSettings'
		| 'requestNewChat'
		| 'openSidebarSearch'
		| 'requestDeleteSelectedChat'
		| 'requestRenameSelectedChat'
		| 'requestRenameRun'
	>;
	navigation: Pick<NavigationStore, 'requestNavigateChatAbove' | 'requestNavigateChatBelow'>;
	localSettings: Pick<LocalSettingsStore, 'globalShortcuts'>;
	commands: ShortcutCommands;
	clipboard: ClipboardShortcutPorts;
	onError(error: unknown): void;
}

function ownsRawKeyboardInput(surface: SurfaceDescriptor | null | undefined): boolean {
	return surface?.type === 'terminal' || surface?.type === 'browser';
}

export class WorkspaceShortcutDispatcher {
	readonly #handlers = new Map<string, Set<WorkspaceSurfaceShortcutHandler>>();
	readonly #localOwners = new Map<HTMLElement, Set<WorkspaceLocalShortcutOwner>>();
	#toggleCommandMenu: (() => void) | null = null;
	#userInteractionGeneration = 0;
	#lastInteractedScrollRegion?: WeakRef<HTMLElement>;
	#lastWheelTarget?: WeakRef<Element>;
	#lastWheelRegionRevision = -1;
	#pendingPointerFocus: { region: HTMLElement } | null = null;
	readonly #clipboard: ClipboardShortcutHandler;

	constructor(private readonly deps: WorkspaceShortcutDeps) {
		this.#clipboard = new ClipboardShortcutHandler({
			...deps.clipboard,
			matches: (id, event) => this.matchesGlobalShortcut(id, event),
			surfaceIdentity: (target) => this.#surfaceIdentity(target),
		});
	}

	setCommandMenuHandler(handler: (() => void) | null): void {
		this.#toggleCommandMenu = handler;
	}

	get userInteractionGeneration(): number {
		return this.#userInteractionGeneration;
	}

	noteUserInteraction(): void {
		this.#userInteractionGeneration += 1;
	}

	registerSurface(surfaceId: string, handler: WorkspaceSurfaceShortcutHandler): () => void {
		let handlers = this.#handlers.get(surfaceId);
		if (!handlers) {
			handlers = new Set();
			this.#handlers.set(surfaceId, handlers);
		}
		handlers.add(handler);
		return () => {
			handlers?.delete(handler);
			if (handlers?.size === 0) this.#handlers.delete(surfaceId);
		};
	}

	registerLocalShortcutOwner(element: HTMLElement, owner: WorkspaceLocalShortcutOwner): () => void {
		let owners = this.#localOwners.get(element);
		if (!owners) {
			owners = new Set();
			this.#localOwners.set(element, owners);
		}
		owners.add(owner);
		return () => {
			owners?.delete(owner);
			if (owners?.size === 0) this.#localOwners.delete(element);
		};
	}

	noteScrollRegionInteraction(
		target: EventTarget | null,
		interaction: WorkspaceScrollInteraction,
	): void {
		if (interaction === 'wheel') {
			const revision = workspaceScrollRegionRevision();
			if (
				!(target instanceof Element) ||
				target !== this.#lastWheelTarget?.deref() ||
				revision !== this.#lastWheelRegionRevision ||
				!this.#lastInteractedScrollRegion?.deref()?.contains(target)
			) {
				const region = closestWorkspaceScrollRegion(target);
				this.#lastWheelTarget = target instanceof Element ? new WeakRef(target) : undefined;
				this.#lastInteractedScrollRegion = region ? new WeakRef(region) : undefined;
				this.#lastWheelRegionRevision = revision;
			}
			this.#pendingPointerFocus = null;
			return;
		}
		this.#lastWheelTarget = undefined;
		const region = closestWorkspaceScrollRegion(target);
		const availableRegion = region && this.#isScrollRegionAvailable(region) ? region : null;
		if (interaction === 'focus') {
			const pendingPointerFocus = this.#pendingPointerFocus;
			this.#pendingPointerFocus = null;
			if (
				!availableRegion &&
				pendingPointerFocus &&
				target instanceof Node &&
				target.contains(pendingPointerFocus.region)
			) {
				return;
			}
		}
		if (interaction === 'pointer') {
			this.#pendingPointerFocus = availableRegion ? { region: availableRegion } : null;
		}
		this.#lastInteractedScrollRegion = availableRegion ? new WeakRef(availableRegion) : undefined;
	}

	matchesGlobalShortcut(id: GlobalShortcutId, event: KeyboardEvent): boolean {
		const binding = getEffectiveGlobalShortcut(id, this.deps.localSettings.globalShortcuts);
		return binding ? globalShortcutMatchesEvent(binding, event) : false;
	}

	handle(event: KeyboardEvent): void {
		if (event.defaultPrevented || isComposingShortcutKey(event)) return;
		let locallyOwned: boolean | null = null;
		const isLocallyOwned = (): boolean => (locallyOwned ??= this.#isLocallyOwned(event));
		if (
			event.key === 'Escape' &&
			this.deps.transients.topVisibleKind() === 'file-dialog' &&
			isLocallyOwned()
		) {
			return;
		}
		if (event.key === 'Escape' && this.deps.transients.handleEscape(event)) return;
		if (this.#clipboard.handle(event, isLocallyOwned)) return;
		const matches = (id: GlobalShortcutId) => this.matchesGlobalShortcut(id, event);
		const explicitOwner = this.#ownerForTarget(event.target);
		const modalOwnsTarget =
			(explicitOwner?.kind === 'surface' || explicitOwner?.kind === 'chat-list') &&
			this.deps.transients.ownsTopModalTarget(event.target);
		if (this.deps.transients.makesMainInert && !modalOwnsTarget) {
			return;
		}
		if (isLocallyOwned()) return;
		if (!event.ctrlKey && !event.metaKey && !event.altKey && event.key.length === 1) return;
		const owner = explicitOwner ?? this.deps.workspace.focusOwner;
		const ownerDescriptor =
			owner.kind === 'surface' || owner.kind === 'window-chrome'
				? this.deps.workspace.layout.surface(owner.surfaceId)
				: null;
		let ownerIsPresented: boolean | undefined;
		const surfaceOwnsInput =
			explicitOwner?.kind === 'surface' &&
			ownsRawKeyboardInput(ownerDescriptor) &&
			(ownerIsPresented = this.deps.workspace.isSurfacePresented(explicitOwner.surfaceId));
		if (matches('toggle-command-palette') && (!surfaceOwnsInput || event.metaKey)) {
			event.preventDefault();
			this.#toggleCommandMenu?.();
			return;
		}
		if (matches('open-settings') && (!surfaceOwnsInput || event.metaKey)) {
			event.preventDefault();
			this.deps.appShell.openSettings();
			return;
		}
		if (matches('new-chat') && !surfaceOwnsInput) {
			event.preventDefault();
			this.deps.appShell.requestNewChat();
			return;
		}
		let halfPageDirection: WorkspaceHalfPageDirection | null = null;
		if (matches('scroll-half-page-up')) halfPageDirection = 'earlier';
		else if (matches('scroll-half-page-down')) halfPageDirection = 'later';
		if (halfPageDirection) {
			if (ownsRawKeyboardInput(ownerDescriptor)) return;
			event.preventDefault();
			event.stopPropagation();
			this.#scrollHalfPage(
				owner,
				event.target,
				halfPageDirection,
				this.deps.transients.makesMainInert,
			);
			return;
		}
		if (matches('toggle-window-fullscreen')) {
			if (this.deps.workspace.isMobile || this.deps.transients.makesMainInert) return;
			event.preventDefault();
			event.stopPropagation();
			if (event.repeat) return;
			void this.deps.workspace.toggleWindowFullscreen().catch((error) => this.deps.onError(error));
			return;
		}
		if (matches('cycle-window-focus')) {
			event.preventDefault();
			this.deps.workspace.cycleWindowFocus(owner);
			return;
		}
		const navigateTabLeft = matches('navigate-tab-left');
		if (navigateTabLeft || matches('navigate-tab-right')) {
			const handled = navigateTabLeft
				? this.deps.workspace.focusPreviousTabInFocusedWindow(owner)
				: this.deps.workspace.focusNextTabInFocusedWindow(owner);
			if (handled) event.preventDefault();
			return;
		}
		if (owner.kind !== 'chat-list') {
			if (!(ownerIsPresented ?? this.deps.workspace.isSurfacePresented(owner.surfaceId))) return;
			const descriptor = ownerDescriptor;
			if (ownsRawKeyboardInput(descriptor)) return;
			if (descriptor?.type === 'file') {
				const commandContext = { viewId: descriptor.fileSessionId, surfaceId: descriptor.id };
				const fileCommand = FILE_SHORTCUT_COMMANDS.find(([id]) => matches(id))?.[1] ?? null;
				if (fileCommand) {
					const ownsBrowserShortcut =
						fileCommand === 'file.save' ||
						fileCommand === 'file.navigate-back' ||
						fileCommand === 'file.navigate-forward';
					if (!ownsBrowserShortcut && !this.deps.commands.isEnabled(fileCommand, commandContext)) {
						return;
					}
					event.preventDefault();
					void this.deps.commands.execute(fileCommand, commandContext);
					return;
				}
			}
		}
		if (owner.kind === 'chat-list' || ownerDescriptor?.type === 'chat') {
			const navigateAbove = matches('navigate-chat-above');
			if (navigateAbove || matches('navigate-chat-below')) {
				if (owner.kind !== 'chat-list' && this.deps.transients.makesMainInert) return;
				event.preventDefault();
				event.stopPropagation();
				if (navigateAbove) this.deps.navigation.requestNavigateChatAbove();
				else this.deps.navigation.requestNavigateChatBelow();
				return;
			}
			if (matches('open-sidebar-search')) {
				event.preventDefault();
				this.deps.appShell.openSidebarSearch();
				return;
			}
			if (matches('rename-chat')) {
				event.preventDefault();
				this.deps.appShell.requestRenameSelectedChat();
				return;
			}
			if (matches('delete-chat')) {
				event.preventDefault();
				this.deps.appShell.requestDeleteSelectedChat();
				return;
			}
		}
		if (ownerDescriptor?.type === 'workflow-run' && matches('rename-chat')) {
			event.preventDefault();
			this.deps.appShell.requestRenameRun(ownerDescriptor.runId);
			return;
		}
		if (owner.kind === 'chat-list') return;
		for (const handler of this.#handlers.get(owner.surfaceId) ?? []) {
			if (handler(event)) return;
		}
	}

	#scrollHalfPage(
		owner: FocusOwner,
		target: EventTarget | null,
		direction: WorkspaceHalfPageDirection,
		restrictToTopModal: boolean,
	): void {
		const directRegion = closestWorkspaceScrollRegion(target);
		if (
			directRegion &&
			this.#isScrollRegionAvailable(directRegion) &&
			this.#ownersMatch(owner, this.#ownerForTarget(directRegion)) &&
			(!restrictToTopModal || this.deps.transients.ownsTopModalTarget(directRegion))
		) {
			scrollWorkspaceRegion(directRegion, direction);
			return;
		}
		if (typeof document === 'undefined') return;
		const regions = Array.from(
			document.querySelectorAll<HTMLElement>(WORKSPACE_SCROLL_REGION_SELECTOR),
		).filter(
			(region) =>
				this.#isScrollRegionAvailable(region) &&
				this.#ownersMatch(owner, this.#ownerForTarget(region)) &&
				(!restrictToTopModal || this.deps.transients.ownsTopModalTarget(region)),
		);
		const lastRegion = this.#lastInteractedScrollRegion?.deref();
		const region =
			(lastRegion && regions.includes(lastRegion) ? lastRegion : null) ??
			regions.find((candidate) => workspaceScrollRegionRole(candidate) === 'primary') ??
			regions[0];
		if (region) scrollWorkspaceRegion(region, direction);
	}

	#isScrollRegionAvailable(element: HTMLElement): boolean {
		return (
			element.isConnected &&
			workspaceScrollRegionRole(element) !== null &&
			!element.closest('[inert], [aria-hidden="true"]')
		);
	}

	#ownersMatch(owner: FocusOwner, candidate: FocusOwner | null): boolean {
		if (!candidate) return false;
		if (owner.kind === 'chat-list' || candidate.kind === 'chat-list') {
			return owner.kind === 'chat-list' && candidate.kind === 'chat-list';
		}
		return owner.surfaceId === candidate.surfaceId;
	}

	#ownerForTarget(target: EventTarget | null): FocusOwner | null {
		if (target instanceof Element) {
			const surface = target.closest<HTMLElement>('[data-workspace-surface-id]');
			if (surface?.dataset.workspaceSurfaceId) {
				return { kind: 'surface' as const, surfaceId: surface.dataset.workspaceSurfaceId };
			}
			if (target.closest('[data-workspace-chat-list]')) return { kind: 'chat-list' as const };
		}
		return null;
	}

	#surfaceIdentity(target: EventTarget | null): string | null {
		const owner = this.#ownerForTarget(target);
		const surfaceId =
			owner?.kind === 'surface' || owner?.kind === 'window-chrome' ? owner.surfaceId : null;
		const descriptor = surfaceId ? this.deps.workspace.layout.surface(surfaceId) : null;
		return descriptor ? JSON.stringify(descriptor) : null;
	}

	#isLocallyOwned(event: KeyboardEvent): boolean {
		if (this.#localOwners.size === 0) return false;
		const visited = new Set<HTMLElement>();
		for (const candidate of event.composedPath()) {
			if (!(candidate instanceof HTMLElement)) continue;
			visited.add(candidate);
			const owners = this.#localOwners.get(candidate);
			if (owners && [...owners].some((owner) => owner(event))) return true;
		}
		if (!(event.target instanceof Node)) return false;
		for (const [element, owners] of this.#localOwners) {
			if (visited.has(element)) continue;
			if (element.contains(event.target) && [...owners].some((owner) => owner(event))) return true;
		}
		return false;
	}
}
