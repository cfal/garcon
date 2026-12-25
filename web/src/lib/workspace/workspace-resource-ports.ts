import type { FileSessionRegistry } from '$lib/files/sessions/file-session-registry.svelte.js';
import type { FileViewSession } from '$lib/files/sessions/file-view-session.svelte.js';
import type { TerminalRegistry } from '$lib/terminal/sessions/terminal-registry.svelte.js';
import type { TerminalClientSession } from '$lib/terminal/sessions/terminal-registry-types.js';
import type { PortableSingletonKind } from './surface-types.js';
import type { CommitController } from '$lib/git/commit/commit-controller.svelte.js';
import type { CanvasController } from '$lib/chat-canvas/canvas-controller.svelte.js';
import type { WorkflowWorkspace } from '$lib/workflows/workflow-workspace.svelte.js';
import type { BrowserTabRegistry } from '$lib/browser/tabs/browser-tab-registry.svelte.js';

type PlacedTerminalSession = Pick<TerminalClientSession, 'metadata' | 'attachmentState'>;
export type WorkspaceTerminals = Pick<
	TerminalRegistry,
	| 'create'
	| 'list'
	| 'displayName'
	| 'executorIdFor'
	| 'requestTermination'
	| 'disposeTerminatedSession'
	| 'prepareRendererTransfer'
	| 'executorInventories'
> & {
	readonly sessions: Readonly<Record<string, PlacedTerminalSession>>;
	readonly orderedSessions: readonly PlacedTerminalSession[];
	readonly pendingCreates: Readonly<
		Record<
			string,
			Pick<
				TerminalRegistry['pendingCreates'][string],
				'requestedInitialWorkingDirectory' | 'executorId'
			>
		>
	>;
};

export type WorkspaceFiles = Pick<FileSessionRegistry, 'destroy' | 'prepareDestructiveViews'> & {
	get(sessionId: string):
		| (Pick<FileViewSession, 'mutationGuarded'> & {
				readonly editor: Pick<
					NonNullable<FileViewSession['editor']>,
					'prepareRendererTransfer'
				> | null;
		  })
		| null;
};

export interface WorkspaceSingletons {
	tickets(): { select(id: string): void };
	ticketsIfPresent(): {
		readonly drafts: {
			readonly pending: boolean;
			readonly needsExitGuard: boolean;
			flush(): void;
		};
	} | null;
	disposeSurface(kind: PortableSingletonKind): void;
	setPresentationVisible(kind: PortableSingletonKind, visible: boolean): void;
	commitIfPresent(): Pick<
		CommitController,
		'canClose' | 'retainedDraftCount' | 'discardDrafts'
	> | null;
	chatCanvasIfPresent(): Pick<CanvasController, 'prepareClose'> | null;
}

type TransferableRenderer = { prepareRendererTransfer(): void };

export type WorkspaceWorkflows = Pick<
	WorkflowWorkspace,
	| 'showLibrary'
	| 'needsCloseConfirmation'
	| 'captureDraftClose'
	| 'disposeSurface'
	| 'reconcileRunSessions'
> & {
	draft(draftId: string): { readonly view: TransferableRenderer } | null;
	run(runId: string): { readonly sourceView: TransferableRenderer | null } | null;
};
export type WorkspaceBrowserTabs = Pick<BrowserTabRegistry, 'open' | 'close' | 'release'>;
