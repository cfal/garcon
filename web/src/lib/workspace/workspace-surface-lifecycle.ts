import * as m from '$lib/paraglide/messages.js';
import type {
	WorkspaceBrowserTabs,
	WorkspaceFiles,
	WorkspaceSingletons,
	WorkspaceWorkflows,
} from './workspace-resource-ports.js';
import {
	isWorkflowSurface,
	type SurfaceDescriptor,
	type WorkspaceLayoutMutation,
} from './surface-types.js';

export interface SurfaceCloseGuardRequest {
	surfaceId: string;
	title: string;
	positionLabel?: string;
	description: string;
	confirmLabel: string;
}

interface SurfaceCloseDependencies {
	files: WorkspaceFiles;
	singletons: WorkspaceSingletons;
	workflows: WorkspaceWorkflows;
	confirmClose(request: SurfaceCloseGuardRequest): Promise<boolean>;
}

export interface CloseLease {
	release(): void;
	canPublish(): boolean;
}

type ClosePreparation = CloseLease | null | Promise<CloseLease | null>;

export function prepareSurfaceClose(
	deps: SurfaceCloseDependencies,
	descriptors: readonly SurfaceDescriptor[],
): ClosePreparation {
	const canvas = descriptors.some(
		(surface) => surface.type === 'singleton' && surface.kind === 'chat-canvas',
	)
		? deps.singletons.chatCanvasIfPresent()
		: null;
	const ticketSurface = descriptors.find(
		(surface) => surface.type === 'singleton' && surface.kind === 'tickets',
	);
	const fileIds = descriptors.flatMap((surface) =>
		surface.type === 'file' ? [surface.fileSessionId] : [],
	);
	const editors = descriptors.filter((surface) => surface.type === 'workflow-editor');
	const approvals = new Map<string, () => boolean>();
	const canPublish = () =>
		editors.every(
			(editor) => !deps.workflows.needsCloseConfirmation(editor) || approvals.get(editor.id)?.(),
		);
	const prepareFiles = (): ClosePreparation => {
		if (!fileIds.length) return { release: () => {}, canPublish };
		return deps.files
			.prepareDestructiveViews(fileIds, 'close')
			.then((release) => (release ? { release, canPublish } : null));
	};

	const prepareCommit = (): ClosePreparation => {
		const commit = descriptors.find(
			(surface): surface is Extract<SurfaceDescriptor, { type: 'singleton'; kind: 'commit' }> =>
				surface.type === 'singleton' && surface.kind === 'commit',
		);
		if (commit) {
			const controller = deps.singletons.commitIfPresent();
			if (controller && !controller.canClose) return null;
			const draftCount = controller?.retainedDraftCount ?? 0;
			if (draftCount > 0)
				return deps
					.confirmClose({
						surfaceId: commit.id,
						title: m.commit_surface_close_title(),
						description:
							draftCount === 1
								? m.commit_surface_close_drafts_singular()
								: m.commit_surface_close_drafts_plural({ count: draftCount }),
						confirmLabel: m.commit_surface_discard_close(),
					})
					.then((confirmed) => (confirmed ? prepareFiles() : null));
		}
		return prepareFiles();
	};

	const prepareRemaining = (start = 0): ClosePreparation => {
		for (let index = start; index < editors.length; index++) {
			const editor = editors[index];
			if (!deps.workflows.needsCloseConfirmation(editor)) continue;
			const draft = deps.workflows.captureDraftClose(editor.draftId);
			if (!draft) continue;
			return deps
				.confirmClose({
					surfaceId: editor.id,
					title: m.workflow_close_editor_title({
						name: draft.displayName.trim() || m.workflow_untitled(),
					}),
					positionLabel: m.workflow_close_editor_position({
						position: index + 1,
						total: editors.length,
					}),
					description: m.workflow_close_draft_description(),
					confirmLabel: m.workflow_close_draft_confirm(),
				})
				.then((confirmed) => {
					if (!confirmed) return null;
					approvals.set(editor.id, draft.isCurrent);
					return prepareRemaining(index + 1);
				});
		}
		return prepareTickets();
	};

	const prepareTickets = (): ClosePreparation => {
		if (ticketSurface) {
			const tickets = deps.singletons.ticketsIfPresent();
			if (tickets?.drafts.pending) return null;
			tickets?.drafts.flush();
			if (tickets?.drafts.needsExitGuard)
				return deps
					.confirmClose({
						surfaceId: ticketSurface.id,
						title: m.tickets_close_surface_title(),
						description: m.tickets_close_surface_description(),
						confirmLabel: m.tickets_close_surface(),
					})
					.then((confirmed) => (confirmed ? prepareCommit() : null));
		}
		return prepareCommit();
	};

	if (!canvas) return prepareRemaining();
	return canvas.prepareClose().then(async (releaseCanvas) => {
		if (!releaseCanvas) return null;
		let remaining: CloseLease | null = null;
		try {
			remaining = await prepareRemaining();
			if (!remaining) return null;
			const { release, canPublish } = remaining;
			return {
				canPublish,
				release() {
					try {
						releaseCanvas();
					} finally {
						release();
					}
				},
			};
		} finally {
			if (!remaining) releaseCanvas();
		}
	});
}

export function surfaceCloseMutation(surface: SurfaceDescriptor): WorkspaceLayoutMutation {
	return surface.type === 'terminal'
		? { type: 'unplace-terminal', terminalId: surface.terminalId }
		: { type: 'remove-surface', surfaceId: surface.id };
}

export function disposeClosedSurface(
	deps: Pick<SurfaceCloseDependencies, 'files' | 'singletons' | 'workflows'> & {
		clearAttachmentError(surfaceId: string): void;
		onTerminalLauncherDismissed?(): void;
		browserTabs?: Pick<WorkspaceBrowserTabs, 'release'>;
	},
	surface: SurfaceDescriptor,
): void | Promise<void> {
	deps.clearAttachmentError(surface.id);
	if (surface.type === 'file') return deps.files.destroy(surface.fileSessionId);
	if (isWorkflowSurface(surface)) deps.workflows.disposeSurface(surface);
	if (surface.type === 'terminal-launcher') deps.onTerminalLauncherDismissed?.();
	if (surface.type === 'browser') deps.browserTabs?.release(surface);
	if (surface.type === 'singleton') {
		if (surface.kind === 'commit') deps.singletons.commitIfPresent()?.discardDrafts();
		deps.singletons.disposeSurface(surface.kind);
	}
}
