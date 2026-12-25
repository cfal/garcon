import {
	PORTABLE_SINGLETON_KINDS,
	browserSurfaceDescriptor,
	chatViewSurfaceId,
	isMobileOnlyCapable,
	portableSingletonDescriptor,
	workflowEditorSurface,
	workflowRunSurface,
	type ActiveSurfaceKind,
	type SurfaceDescriptor,
	type WorkspaceLayoutMutation,
	type WorkspaceLayoutSnapshot,
} from '../surface-types.js';
import { CANONICAL_WINDOW_ID, canonicalWorkspaceSnapshot } from '../canonical-layout.js';
import { reduceWorkspaceLayout } from '../workspace-layout.svelte.js';

export const SURFACE_KINDS_UNDER_TEST = [
	...PORTABLE_SINGLETON_KINDS,
	'chat',
	'terminal',
	'terminal-launcher',
	'file',
	'browser',
	'workflow-editor',
	'workflow-run',
] as const satisfies readonly ActiveSurfaceKind[];

export type DesktopScope =
	| 'workspace-project'
	| 'workspace'
	| 'chat'
	| 'terminal'
	| 'file'
	| 'browser-tab'
	| 'workflow-draft'
	| 'workflow-run';

export interface SurfaceKindBehaviour {
	readonly desktopScope: DesktopScope;
	readonly phoneNavigation: 'tab-bar' | 'frame-header' | 'own-header';
	readonly closesOnDesktopReturn: boolean;
	readonly phoneRetention: 'kept' | 'discarded-when-left';
	readonly recordsReturnTarget: boolean;
}

export const SURFACE_KIND_BEHAVIOUR = {
	chat: {
		desktopScope: 'chat',
		phoneNavigation: 'tab-bar',
		closesOnDesktopReturn: false,
		phoneRetention: 'kept',
		recordsReturnTarget: false,
	},
	terminal: {
		desktopScope: 'terminal',
		phoneNavigation: 'tab-bar',
		closesOnDesktopReturn: false,
		phoneRetention: 'kept',
		recordsReturnTarget: false,
	},
	'terminal-launcher': {
		desktopScope: 'terminal',
		phoneNavigation: 'tab-bar',
		closesOnDesktopReturn: false,
		phoneRetention: 'kept',
		recordsReturnTarget: false,
	},
	git: {
		desktopScope: 'workspace-project',
		phoneNavigation: 'tab-bar',
		closesOnDesktopReturn: false,
		phoneRetention: 'kept',
		recordsReturnTarget: false,
	},
	files: {
		desktopScope: 'workspace-project',
		phoneNavigation: 'tab-bar',
		closesOnDesktopReturn: false,
		phoneRetention: 'kept',
		recordsReturnTarget: false,
	},
	file: {
		desktopScope: 'file',
		phoneNavigation: 'own-header',
		closesOnDesktopReturn: false,
		phoneRetention: 'kept',
		recordsReturnTarget: true,
	},
	browser: {
		desktopScope: 'browser-tab',
		phoneNavigation: 'own-header',
		closesOnDesktopReturn: false,
		phoneRetention: 'kept',
		recordsReturnTarget: true,
	},
	'git-history': {
		desktopScope: 'workspace-project',
		phoneNavigation: 'own-header',
		closesOnDesktopReturn: true,
		phoneRetention: 'kept',
		recordsReturnTarget: true,
	},
	'git-compare': {
		desktopScope: 'workspace-project',
		phoneNavigation: 'own-header',
		closesOnDesktopReturn: true,
		phoneRetention: 'kept',
		recordsReturnTarget: true,
	},
	tickets: {
		desktopScope: 'workspace',
		phoneNavigation: 'own-header',
		closesOnDesktopReturn: false,
		phoneRetention: 'kept',
		recordsReturnTarget: false,
	},
	commit: {
		desktopScope: 'workspace-project',
		phoneNavigation: 'frame-header',
		closesOnDesktopReturn: false,
		phoneRetention: 'kept',
		recordsReturnTarget: true,
	},
	'pull-requests': {
		desktopScope: 'workspace-project',
		phoneNavigation: 'frame-header',
		closesOnDesktopReturn: false,
		phoneRetention: 'kept',
		recordsReturnTarget: false,
	},
	'chat-map': {
		desktopScope: 'workspace',
		phoneNavigation: 'frame-header',
		closesOnDesktopReturn: false,
		phoneRetention: 'kept',
		recordsReturnTarget: false,
	},
	'chat-canvas': {
		desktopScope: 'workspace',
		phoneNavigation: 'frame-header',
		closesOnDesktopReturn: false,
		phoneRetention: 'kept',
		recordsReturnTarget: false,
	},
	'chat-board': {
		desktopScope: 'workspace',
		phoneNavigation: 'frame-header',
		closesOnDesktopReturn: false,
		phoneRetention: 'kept',
		recordsReturnTarget: false,
	},
	usage: {
		desktopScope: 'workspace',
		phoneNavigation: 'frame-header',
		closesOnDesktopReturn: false,
		phoneRetention: 'kept',
		recordsReturnTarget: false,
	},
	'workflow-editor': {
		desktopScope: 'workflow-draft',
		phoneNavigation: 'frame-header',
		closesOnDesktopReturn: false,
		phoneRetention: 'kept',
		recordsReturnTarget: true,
	},
	'workflow-run': {
		desktopScope: 'workflow-run',
		phoneNavigation: 'frame-header',
		closesOnDesktopReturn: true,
		phoneRetention: 'discarded-when-left',
		recordsReturnTarget: true,
	},
} satisfies Record<ActiveSurfaceKind, SurfaceKindBehaviour>;

export function surfaceOfKind(kind: ActiveSurfaceKind): SurfaceDescriptor {
	switch (kind) {
		case 'chat':
			return { id: chatViewSurfaceId(CANONICAL_WINDOW_ID), type: 'chat', chatId: 'chat-a' };
		case 'terminal':
			return { id: 'terminal:terminal-a', type: 'terminal', terminalId: 'terminal-a' };
		case 'terminal-launcher':
			return { id: 'terminal-launcher', type: 'terminal-launcher' };
		case 'file':
			return { id: 'file:file-a', type: 'file', fileSessionId: 'file-a' };
		case 'browser':
			return browserSurfaceDescriptor({
				executorId: 'local',
				runtimeId: 'runtime-a',
				tabId: 'tab-a',
			});
		case 'workflow-editor':
			return workflowEditorSurface('draft-a');
		case 'workflow-run':
			return workflowRunSurface('run-a');
		default:
			return portableSingletonDescriptor(kind);
	}
}

function phoneRegistration(
	base: WorkspaceLayoutSnapshot,
	surface: SurfaceDescriptor,
): WorkspaceLayoutMutation[] {
	if (base.surfaces[surface.id]) return [];
	return [
		isMobileOnlyCapable(surface)
			? { type: 'register-surface', surface }
			: { type: 'register-surface', surface, windowId: CANONICAL_WINDOW_ID },
	];
}

export function snapshotWithActivePhoneSurface(
	base: WorkspaceLayoutSnapshot,
	surface: SurfaceDescriptor,
): WorkspaceLayoutSnapshot {
	return reduceWorkspaceLayout(base, [
		...phoneRegistration(base, surface),
		{ type: 'set-mobile-presentation', activeId: surface.id, returnStack: base.mobileReturnStack },
	]);
}

export function snapshotWithOpenDesktopSurface(
	surface: SurfaceDescriptor,
): WorkspaceLayoutSnapshot {
	const base = canonicalWorkspaceSnapshot();
	if (base.surfaces[surface.id]) return base;
	return reduceWorkspaceLayout(base, [
		{ type: 'register-surface', surface, windowId: CANONICAL_WINDOW_ID },
		{ type: 'activate-window-tab', windowId: CANONICAL_WINDOW_ID, surfaceId: surface.id },
	]);
}
