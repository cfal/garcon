export const TERMINAL_LAUNCHER_ID = 'terminal-launcher' as const;
export const MAX_MOBILE_RETURN_TARGETS = 32;
export const WORKSPACE_WINDOW_RESOURCE_CEILING = 25;
export const MIN_PARTITION_RATIO = 0.15;
export const MAX_PARTITION_RATIO = 0.85;
const SINGLETON_SURFACE_KINDS = [
	'git',
	'git-history',
	'git-compare',
	'pull-requests',
	'files',
	'commit',
	'chat-map',
	'chat-canvas',
	'chat-board',
	'tickets',
	'usage',
] as const;
export type PortableSingletonKind = (typeof SINGLETON_SURFACE_KINDS)[number];
export const PORTABLE_SINGLETON_KINDS: readonly PortableSingletonKind[] = SINGLETON_SURFACE_KINDS;

export type WorkspaceWindowId = `window-${string}`;
export type WorkspacePartitionId = `partition-${string}`;
export type WorkspacePartitionDirection = 'horizontal' | 'vertical';
export const WORKSPACE_WINDOW_EDGES = ['left', 'right', 'top', 'bottom'] as const;
export type WorkspaceWindowEdge = (typeof WORKSPACE_WINDOW_EDGES)[number];
export type ChatViewSurfaceId = `chat-view:${WorkspaceWindowId}`;

export type PresentationHostId = WorkspaceWindowId | 'mobile' | 'dialog';
export type DesktopPlacement =
	| { type: 'window'; windowId: WorkspaceWindowId }
	| { type: 'new-window'; anchorWindowId: WorkspaceWindowId }
	| { type: 'dialog' };

export type FocusOwner =
	| { kind: 'surface'; surfaceId: string }
	| { kind: 'chat-list' }
	| { kind: 'window-chrome'; windowId: WorkspaceWindowId; surfaceId: string };

export type PortableSingletonDescriptor = {
	[K in PortableSingletonKind]: {
		id: `singleton:${K}`;
		type: 'singleton';
		kind: K;
	};
}[PortableSingletonKind];

export interface ChatViewSurfaceDescriptor {
	readonly id: ChatViewSurfaceId;
	readonly type: 'chat';
	readonly chatId: string | null;
}

export type SurfaceDescriptor =
	| ChatViewSurfaceDescriptor
	| PortableSingletonDescriptor
	| { id: string; type: 'terminal'; terminalId: string }
	| { id: string; type: 'file'; fileSessionId: string }
	| BrowserSurfaceDescriptor
	| WorkflowEditorSurfaceDescriptor
	| WorkflowRunSurfaceDescriptor
	| { id: typeof TERMINAL_LAUNCHER_ID; type: 'terminal-launcher' };

export interface WorkflowEditorSurfaceDescriptor {
	readonly id: `workflow-editor:${string}`;
	readonly type: 'workflow-editor';
	readonly draftId: string;
}

export interface WorkflowRunSurfaceDescriptor {
	readonly id: `workflow-run:${string}`;
	readonly type: 'workflow-run';
	readonly runId: string;
}

export type WorkflowSurfaceDescriptor =
	WorkflowEditorSurfaceDescriptor | WorkflowRunSurfaceDescriptor;

export type ConversationSurfaceDescriptor =
	ChatViewSurfaceDescriptor | WorkflowRunSurfaceDescriptor;

export interface BrowserSurfaceDescriptor {
	readonly id: string;
	readonly type: 'browser';
	readonly executorId: string;
	readonly runtimeId: string;
	readonly tabId: string;
}

export type ActiveSurfaceKind =
	| PortableSingletonKind
	| 'chat'
	| 'terminal'
	| 'file'
	| 'workflow-editor'
	| 'browser'
	| 'workflow-run'
	| 'terminal-launcher';

export type PhoneNavigation = 'tab-bar' | 'frame-header' | 'own-header';
type MobileOnlySurfaceKind = Exclude<ActiveSurfaceKind, 'chat' | 'terminal' | 'terminal-launcher'>;
type MobileOnlySurfaceDescriptor = Extract<
	SurfaceDescriptor,
	{ type: 'file' | 'browser' | 'workflow-editor' | 'workflow-run' | 'singleton' }
>;

interface SurfaceKindDefinition {
	readonly phoneNavigation: PhoneNavigation;
}

type SurfaceKindDefinitions = {
	readonly [K in ActiveSurfaceKind]: SurfaceKindDefinition &
		(K extends MobileOnlySurfaceKind ? { readonly recordsReturnTarget: boolean } : unknown) &
		(K extends PortableSingletonKind
			? { readonly projectBound: boolean; readonly desktopReturn: 'keep' | 'close' }
			: unknown);
};

export const SURFACE_KINDS = {
	chat: {
		phoneNavigation: 'tab-bar',
	},
	terminal: {
		phoneNavigation: 'tab-bar',
	},
	'terminal-launcher': {
		phoneNavigation: 'tab-bar',
	},
	git: {
		projectBound: true,
		phoneNavigation: 'tab-bar',
		desktopReturn: 'keep',
		recordsReturnTarget: false,
	},
	files: {
		projectBound: true,
		phoneNavigation: 'tab-bar',
		desktopReturn: 'keep',
		recordsReturnTarget: false,
	},
	file: {
		phoneNavigation: 'own-header',
		recordsReturnTarget: true,
	},
	browser: {
		phoneNavigation: 'own-header',
		recordsReturnTarget: true,
	},
	'git-history': {
		projectBound: true,
		phoneNavigation: 'own-header',
		desktopReturn: 'close',
		recordsReturnTarget: true,
	},
	'git-compare': {
		projectBound: true,
		phoneNavigation: 'own-header',
		desktopReturn: 'close',
		recordsReturnTarget: true,
	},
	tickets: {
		projectBound: false,
		phoneNavigation: 'own-header',
		desktopReturn: 'keep',
		recordsReturnTarget: false,
	},
	commit: {
		projectBound: true,
		phoneNavigation: 'frame-header',
		desktopReturn: 'keep',
		recordsReturnTarget: true,
	},
	'pull-requests': {
		projectBound: true,
		phoneNavigation: 'frame-header',
		desktopReturn: 'keep',
		recordsReturnTarget: false,
	},
	'chat-map': {
		projectBound: false,
		phoneNavigation: 'frame-header',
		desktopReturn: 'keep',
		recordsReturnTarget: false,
	},
	'chat-canvas': {
		projectBound: false,
		phoneNavigation: 'frame-header',
		desktopReturn: 'keep',
		recordsReturnTarget: false,
	},
	'chat-board': {
		projectBound: false,
		phoneNavigation: 'frame-header',
		desktopReturn: 'keep',
		recordsReturnTarget: false,
	},
	usage: {
		projectBound: false,
		phoneNavigation: 'frame-header',
		desktopReturn: 'keep',
		recordsReturnTarget: false,
	},
	'workflow-editor': {
		phoneNavigation: 'frame-header',
		recordsReturnTarget: true,
	},
	'workflow-run': {
		phoneNavigation: 'frame-header',
		recordsReturnTarget: true,
	},
} satisfies SurfaceKindDefinitions;

export interface WorkspaceWindowTabState {
	readonly order: readonly string[];
	readonly activeId: string;
	readonly mru: readonly string[];
}

export interface WorkspaceWindowNode {
	readonly type: 'window';
	readonly id: WorkspaceWindowId;
	readonly tabs: WorkspaceWindowTabState;
}

export interface WorkspaceChatTile {
	readonly windowId: WorkspaceWindowId;
	readonly chatId: string;
}

export interface WorkspacePartitionNode {
	readonly type: 'partition';
	readonly id: WorkspacePartitionId;
	readonly direction: WorkspacePartitionDirection;
	readonly ratio: number;
	readonly children: readonly [DesktopWorkspaceNode, DesktopWorkspaceNode];
}

export type DesktopWorkspaceNode = WorkspaceWindowNode | WorkspacePartitionNode;

export interface MobileReturnTarget {
	invokerSurfaceId: string;
	invokerHost: WorkspaceWindowId | 'mobile';
	chatId: string | null;
	projectPath: string | null;
	routeIdentity: string;
}

export interface WorkspaceLayoutSnapshot {
	readonly desktopRoot: DesktopWorkspaceNode;
	readonly surfaces: Readonly<Record<string, SurfaceDescriptor>>;
	readonly fullscreenWindowId: WorkspaceWindowId | null;
	readonly dialogFileSurfaceId: string | null;
	readonly mobileActiveSurfaceId: string;
	readonly mobileOnlySurfaceIds: readonly string[];
	readonly mobileReturnStack: readonly MobileReturnTarget[];
	readonly unplacedTerminalIds: readonly string[];
}

export function isConversationSurface(
	surface: SurfaceDescriptor | null | undefined,
): surface is ConversationSurfaceDescriptor {
	return surface?.type === 'chat' || surface?.type === 'workflow-run';
}

export function workspaceConversationCount(
	snapshot: Pick<WorkspaceLayoutSnapshot, 'surfaces'>,
): number {
	return Object.values(snapshot.surfaces).filter(isConversationSurface).length;
}

export interface WorkspaceLayoutReader {
	readonly revision: number;
	readonly snapshot: WorkspaceLayoutSnapshot;
	readonly defaultWindowId: WorkspaceWindowId;
	readonly defaultActiveId: string;
	surface(surfaceId: string): SurfaceDescriptor | null;
}

export interface WorkspaceLayoutCommitPort {
	publish(expectedRevision: number, next: WorkspaceLayoutSnapshot): boolean;
}

export type WorkspaceLayoutMutation =
	| {
			type: 'tile-chats';
			partitionId: WorkspacePartitionId;
			rows: readonly (readonly WorkspaceChatTile[])[];
	  }
	| {
			type: 'merge-window';
			sourceWindowId: WorkspaceWindowId;
			destinationWindowId: WorkspaceWindowId;
	  }
	| {
			type: 'register-surface';
			surface: SurfaceDescriptor;
			windowId?: WorkspaceWindowId;
			index?: number;
	  }
	| {
			type: 'register-surface-in-new-window';
			surface: SurfaceDescriptor;
			targetWindowId: WorkspaceWindowId;
			edge: WorkspaceWindowEdge;
			newWindowId: WorkspaceWindowId;
			partitionId: WorkspacePartitionId;
	  }
	| {
			type: 'open-chat-in-new-window';
			chatId: string;
			targetWindowId: WorkspaceWindowId;
			edge: WorkspaceWindowEdge;
			newWindowId: WorkspaceWindowId;
			partitionId: WorkspacePartitionId;
	  }
	| { type: 'set-window-chat'; windowId: WorkspaceWindowId; chatId: string | null }
	| { type: 'replace-surface'; previousId: string; surface: SurfaceDescriptor }
	| { type: 'swap-terminal-placements'; firstSurfaceId: string; secondSurfaceId: string }
	| {
			type: 'swap-window-conversations';
			firstWindowId: WorkspaceWindowId;
			secondWindowId: WorkspaceWindowId;
	  }
	| { type: 'activate-window-tab'; windowId: WorkspaceWindowId; surfaceId: string }
	| {
			type: 'move-tab';
			surfaceId: string;
			destinationWindowId: WorkspaceWindowId;
			index?: number;
	  }
	| {
			type: 'move-chat-to-window';
			sourceWindowId: WorkspaceWindowId;
			destinationWindowId: WorkspaceWindowId;
			index?: number;
	  }
	| {
			type: 'assign-to-window';
			surfaceId: string;
			destinationWindowId: WorkspaceWindowId;
			index?: number;
	  }
	| {
			type: 'move-tab-to-new-window';
			surfaceId: string;
			targetWindowId: WorkspaceWindowId;
			edge: WorkspaceWindowEdge;
			newWindowId: WorkspaceWindowId;
			partitionId: WorkspacePartitionId;
	  }
	| { type: 'close-window'; windowId: WorkspaceWindowId }
	| { type: 'set-partition-ratio'; partitionId: WorkspacePartitionId; ratio: number }
	| { type: 'set-fullscreen-window'; windowId: WorkspaceWindowId | null }
	| { type: 'place-in-dialog'; surfaceId: string }
	| {
			type: 'move-dialog-to-window';
			surfaceId: string;
			destinationWindowId: WorkspaceWindowId;
			index?: number;
	  }
	| { type: 'unplace-terminal'; terminalId: string }
	| { type: 'forget-terminal'; terminalId: string }
	| { type: 'remove-surface'; surfaceId: string }
	| {
			type: 'set-mobile-presentation';
			activeId: string;
			returnStack: readonly MobileReturnTarget[];
	  };

export function chatViewSurfaceId(windowId: WorkspaceWindowId): ChatViewSurfaceId {
	return `chat-view:${windowId}`;
}

export function singletonSurfaceId<K extends PortableSingletonKind>(kind: K): `singleton:${K}` {
	return `singleton:${kind}`;
}

export function portableSingletonDescriptor(
	kind: PortableSingletonKind,
): PortableSingletonDescriptor {
	return { id: singletonSurfaceId(kind), type: 'singleton', kind } as PortableSingletonDescriptor;
}

export function surfaceKind(surface: MobileOnlySurfaceDescriptor): MobileOnlySurfaceKind;
export function surfaceKind(surface: SurfaceDescriptor): ActiveSurfaceKind;
export function surfaceKind(surface: SurfaceDescriptor): ActiveSurfaceKind {
	return surface.type === 'singleton' ? surface.kind : surface.type;
}

export function isProjectSingletonKind(kind: PortableSingletonKind): boolean {
	return SURFACE_KINDS[kind].projectBound;
}

export function terminalSurfaceId(terminalId: string): string {
	return `terminal:${terminalId}`;
}

export function fileSurfaceId(fileSessionId: string): string {
	return `file:${fileSessionId}`;
}

export function workflowEditorSurface(draftId: string): WorkflowEditorSurfaceDescriptor {
	return { id: `workflow-editor:${draftId}`, type: 'workflow-editor', draftId };
}

export function workflowRunSurface(runId: string): WorkflowRunSurfaceDescriptor {
	return { id: `workflow-run:${runId}`, type: 'workflow-run', runId };
}

export function isWorkflowSurface(
	surface: SurfaceDescriptor | null | undefined,
): surface is WorkflowSurfaceDescriptor {
	return surface?.type === 'workflow-editor' || surface?.type === 'workflow-run';
}

export function isWorkflowRunSurface(
	surface: SurfaceDescriptor | null | undefined,
): surface is WorkflowRunSurfaceDescriptor {
	return surface?.type === 'workflow-run';
}

export function isMobileOnlyCapable(
	surface: SurfaceDescriptor,
): surface is MobileOnlySurfaceDescriptor {
	return (
		surface.type === 'file' ||
		isPortableSingleton(surface) ||
		isWorkflowSurface(surface) ||
		surface.type === 'browser'
	);
}

export function browserSurfaceId(tab: {
	readonly executorId: string;
	readonly runtimeId: string;
	readonly tabId: string;
}): string {
	return `browser:${[tab.executorId, tab.runtimeId, tab.tabId].map(encodeURIComponent).join('/')}`;
}

export function browserSurfaceDescriptor(tab: {
	readonly executorId: string;
	readonly runtimeId: string;
	readonly tabId: string;
}): BrowserSurfaceDescriptor {
	return {
		id: browserSurfaceId(tab),
		type: 'browser',
		executorId: tab.executorId,
		runtimeId: tab.runtimeId,
		tabId: tab.tabId,
	};
}

export function isPortableSingleton(
	surface: SurfaceDescriptor,
): surface is PortableSingletonDescriptor {
	return surface.type === 'singleton';
}

export function partitionDirectionForEdge(edge: WorkspaceWindowEdge): WorkspacePartitionDirection {
	return edge === 'left' || edge === 'right' ? 'horizontal' : 'vertical';
}

export function windowEdgePosition(edge: WorkspaceWindowEdge): 'before' | 'after' {
	return edge === 'left' || edge === 'top' ? 'before' : 'after';
}
