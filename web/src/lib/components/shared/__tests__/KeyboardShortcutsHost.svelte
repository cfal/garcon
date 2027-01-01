<script lang="ts">
	import { untrack } from 'svelte';
	import KeyboardShortcuts from '../KeyboardShortcuts.svelte';
	import { setAppShell, setNavigation, setWorkspaceShortcuts } from '$lib/context';
	import {
		WorkspaceShortcutDispatcher,
		type WorkspaceShortcutDeps,
	} from '$lib/workspace/workspace-shortcuts';
	import { CANONICAL_CHAT_SURFACE_ID } from '$lib/workspace/canonical-layout.js';
	import { WorkspaceInteractionGate } from '$lib/workspace/workspace-interaction-gate.svelte';
	import {
		TransientLayerRegistry,
		type TransientLayerKind,
	} from '$lib/workspace/transient-layers.svelte';
	import type { GlobalShortcutOverrides } from '$lib/workspace/global-shortcuts.js';
	import type { ClipboardShortcutPorts } from '$lib/workspace/clipboard-shortcuts.js';
	import { inertClipboardShortcutPorts } from '../../../../test/clipboard-shortcuts';
	import type { LocalSettingsStore } from '$lib/stores/local-settings.svelte.js';
	import type { FocusOwner } from '$lib/workspace/surface-types.js';
	import { workflowRunSurface } from '$lib/workspace/surface-types.js';
	import type { Attachment } from 'svelte/attachments';
	import type { Snippet } from 'svelte';
	import {
		managedWorkspaceScrollRegion,
		type WorkspaceHalfPageDirection,
	} from '$lib/workspace/workspace-scroll-region.js';

	interface KeyboardShortcutsHostProps {
		authSuspended?: boolean;
		appShell: {
			openSidebarSearch: () => void;
			requestNewChat: () => void;
			requestRenameSelectedChat: () => void;
			requestRenameRun: (runId: string) => void;
			requestDeleteSelectedChat: () => void;
			openSettings: () => void;
		};
		navigation: {
			requestNavigateChatAbove: () => void;
			requestNavigateChatBelow: () => void;
		};
		onToggleCommandMenu?: () => void;
		focusOwner?: 'chat-list' | 'chat' | 'file' | 'terminal' | 'browser' | 'workflow-run';
		transientKind?: TransientLayerKind | null;
		transientSurface?: boolean;
		transientSurfaceId?: string;
		onFileSave?: () => void;
		commands?: WorkspaceShortcutDeps['commands'];
		onFocusPreviousTab?: () => boolean;
		onFocusNextTab?: () => boolean;
		onCycleWindowFocus?: () => void;
		onToggleWindowFullscreen?: () => Promise<void>;
		onShortcutError?: (error: unknown) => void;
		isMobile?: boolean;
		onTransientEscape?: () => void;
		onSurfaceEscape?: () => void;
		onPrimaryScroll?: (direction: WorkspaceHalfPageDirection) => void;
		onContextualScroll?: (direction: WorkspaceHalfPageDirection) => void;
		onTransientScroll?: (direction: WorkspaceHalfPageDirection) => void;
		localShortcutOwner?: (event: KeyboardEvent) => boolean;
		onLocalKeydown?: (event: KeyboardEvent) => void;
		globalShortcuts?: GlobalShortcutOverrides;
		clipboard?: ClipboardShortcutPorts;
		chatId?: string;
		children?: Snippet;
	}

	let {
		children,
		authSuspended = false,
		appShell,
		navigation,
		onToggleCommandMenu,
		focusOwner = 'chat-list',
		chatId = 'chat-1',
		transientKind = null,
		transientSurface = false,
		transientSurfaceId,
		onFileSave = () => undefined,
		commands,
		onFocusPreviousTab = () => true,
		onFocusNextTab = () => true,
		onCycleWindowFocus = () => undefined,
		onToggleWindowFullscreen = async () => undefined,
		onShortcutError = () => undefined,
		isMobile = false,
		onTransientEscape = () => undefined,
		onSurfaceEscape = () => undefined,
		onPrimaryScroll,
		onContextualScroll,
		onTransientScroll,
		localShortcutOwner,
		onLocalKeydown = () => undefined,
		globalShortcuts = {},
		clipboard = inertClipboardShortcutPorts,
	}: KeyboardShortcutsHostProps = $props();
	const runSurface = workflowRunSurface('run-1');
	let transientElement = $state<HTMLElement | null>(null);
	const primaryScrollRegion = managedWorkspaceScrollRegion('primary', (_element, direction) =>
		onPrimaryScroll?.(direction),
	);
	const contextualScrollRegion = managedWorkspaceScrollRegion('contextual', (_element, direction) =>
		onContextualScroll?.(direction),
	);
	const transientScrollRegion = managedWorkspaceScrollRegion('primary', (_element, direction) =>
		onTransientScroll?.(direction),
	);

	const appShellPort = {
		get openSidebarSearch() {
			return appShell.openSidebarSearch;
		},
		get requestNewChat() {
			return appShell.requestNewChat;
		},
		get requestRenameSelectedChat() {
			return appShell.requestRenameSelectedChat;
		},
		get requestRenameRun() {
			return appShell.requestRenameRun;
		},
		get requestDeleteSelectedChat() {
			return appShell.requestDeleteSelectedChat;
		},
		get openSettings() {
			return appShell.openSettings;
		},
	} as never;
	setAppShell(appShellPort);

	const navigationPort = {
		get requestNavigateChatAbove() {
			return navigation.requestNavigateChatAbove;
		},
		get requestNavigateChatBelow() {
			return navigation.requestNavigateChatBelow;
		},
	} as never;
	setNavigation(navigationPort);

	const workspace = {
		isSurfacePresented: () => true,
		focusPreviousTabInFocusedWindow: (owner?: FocusOwner) =>
			owner?.kind === 'chat-list' ? false : onFocusPreviousTab(),
		focusNextTabInFocusedWindow: (owner?: FocusOwner) =>
			owner?.kind === 'chat-list' ? false : onFocusNextTab(),
		cycleWindowFocus: () => onCycleWindowFocus(),
		toggleWindowFullscreen: () => onToggleWindowFullscreen(),
		get isMobile() {
			return isMobile;
		},
		get focusOwner() {
			if (focusOwner === 'chat-list') return { kind: 'chat-list' as const };
			let surfaceId: string = CANONICAL_CHAT_SURFACE_ID;
			if (focusOwner === 'file') surfaceId = 'file:file-session';
			else if (focusOwner === 'terminal') surfaceId = 'terminal:one';
			else if (focusOwner === 'browser') surfaceId = 'browser:one';
			else if (focusOwner === 'workflow-run') surfaceId = runSurface.id;
			return { kind: 'surface' as const, surfaceId };
		},
		layout: {
			surface: (surfaceId: string) => {
				if (surfaceId === runSurface.id) return runSurface;
				if (surfaceId === 'file:file-session')
					return { id: surfaceId, type: 'file', fileSessionId: 'file-session' };
				if (surfaceId === 'terminal:one')
					return { id: surfaceId, type: 'terminal', terminalId: 'one' };
				if (surfaceId === 'browser:one')
					return {
						id: surfaceId,
						type: 'browser',
						executorId: 'local',
						runtimeId: 'runtime-1',
						tabId: 'one',
					};
				return { id: CANONICAL_CHAT_SURFACE_ID, type: 'chat', chatId };
			},
		},
	} satisfies WorkspaceShortcutDeps['workspace'];
	const transients = new TransientLayerRegistry(new WorkspaceInteractionGate());
	const initialTransientKind = untrack(() => transientKind);
	if (initialTransientKind) {
		transients.register({
			id: `test-${initialTransientKind}`,
			kind: initialTransientKind,
			modality:
				initialTransientKind === 'menu' || initialTransientKind === 'popover'
					? 'nonmodal'
					: 'main-inert',
			isOpen: () => true,
			element: () => transientElement,
			onEscape: () => {
				onTransientEscape();
				return true;
			},
			restoreFocus: () => undefined,
		});
	}
	const shortcuts = new WorkspaceShortcutDispatcher({
		workspace,
		transients,
		onError: (error) => onShortcutError(error),
		appShell: appShellPort,
		navigation: navigationPort,
		get commands() {
			return (
				commands ?? {
					isEnabled: () => true,
					execute: async (id) => {
						if (id === 'file.save') onFileSave();
						return true;
					},
				}
			);
		},
		localSettings: {
			get globalShortcuts() {
				return globalShortcuts;
			},
		} satisfies Pick<LocalSettingsStore, 'globalShortcuts'>,
		get clipboard() {
			return clipboard;
		},
	});
	const localShortcutBoundary: Attachment<HTMLElement> = (element) =>
		localShortcutOwner
			? shortcuts.registerLocalShortcutOwner(element, (event) => localShortcutOwner(event))
			: undefined;
	shortcuts.registerSurface(CANONICAL_CHAT_SURFACE_ID, (event) => {
		if (event.key !== 'Escape') return false;
		onSurfaceEscape();
		return true;
	});
	setWorkspaceShortcuts(shortcuts);
</script>

<KeyboardShortcuts {onToggleCommandMenu} {authSuspended} />

{#if localShortcutOwner && !transientKind}
	<div data-workspace-surface-id={CANONICAL_CHAT_SURFACE_ID} {@attach localShortcutBoundary}>
		<button type="button" aria-label="Local shortcut target" onkeydown={onLocalKeydown}
			>Local</button
		>
		<input aria-label="Local shortcut input" onkeydown={onLocalKeydown} />
	</div>
{/if}

{#if onPrimaryScroll || onContextualScroll}
	<div
		data-workspace-chat-list={focusOwner === 'chat-list' ? '' : undefined}
		data-workspace-surface-id={focusOwner === 'chat'
			? CANONICAL_CHAT_SURFACE_ID
			: focusOwner === 'file'
				? 'file:file-session'
				: undefined}
	>
		<button type="button" aria-label="Surface toolbar">Toolbar</button>
		{#if onPrimaryScroll}
			<div {@attach primaryScrollRegion}>
				<button type="button" aria-label="Primary scroll region">Primary</button>
				{#if focusOwner === 'file'}
					<textarea aria-label="File editor input"></textarea>
				{/if}
			</div>
		{/if}
		{#if onContextualScroll}
			<div {@attach contextualScrollRegion}>
				<button type="button" aria-label="Contextual scroll region">Contextual</button>
				<span data-testid="contextual-content">Content</span>
			</div>
		{/if}
	</div>
{/if}

{#if focusOwner === 'chat'}
	<div data-workspace-surface-id={CANONICAL_CHAT_SURFACE_ID}>
		<textarea aria-label="Chat input"></textarea>
	</div>
{/if}

{#if focusOwner === 'terminal'}
	<div data-workspace-surface-id="terminal:one" data-terminal-host>
		<input aria-label="Terminal input" />
	</div>
{/if}

{#if focusOwner === 'browser'}
	<div data-workspace-surface-id="browser:one">
		<textarea aria-label="Browser page input" data-browser-viewer-input></textarea>
	</div>
{/if}

{#if transientKind}
	<div
		bind:this={transientElement}
		{@attach localShortcutOwner && localShortcutBoundary}
		data-workspace-surface-id={transientSurfaceId ??
			(transientSurface ? 'file:file-session' : undefined)}
		role={transientKind === 'menu' ? 'menu' : transientKind === 'popover' ? 'region' : 'dialog'}
	>
		<button type="button" aria-label="Transient toolbar">Toolbar</button>
		<input aria-label="Transient input" onkeydown={onLocalKeydown} />
		{#if onTransientScroll}
			<div aria-label="Transient scroll region" {@attach transientScrollRegion}>Transient</div>
		{/if}
	</div>
{/if}

{@render children?.()}
