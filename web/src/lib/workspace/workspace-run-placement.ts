import {
	chatViewSurfaceId,
	isWorkflowRunSurface,
	workflowRunSurface,
	type ChatViewSurfaceId,
	type MobileReturnTarget,
	type WorkspaceLayoutMutation,
	type WorkspaceLayoutReader,
	type WorkspaceLayoutSnapshot,
	type WorkflowRunSurfaceDescriptor,
	type WorkflowSurfaceDescriptor,
	type WorkspaceWindowId,
} from './surface-types.js';
import { windowIdOfSurface } from './window-tree.js';
import {
	StaleConversationPlacement,
	type ConversationPlacementRequest,
	conversationPlacementGuard,
	isTargetConversationReserved,
	resolveDisplacedWindowChat,
} from './workspace-conversation-slot.js';
import {
	deferredChatSurfaceTransferPublication,
	type ChatSurfaceTransfer,
} from './chat-surface-transfer.js';
import type { WorkspaceCommitOptions, WorkspacePublication } from './workspace-commit.js';
import type { WorkspaceMutationPlan } from './workspace-transition-arbiter.js';

interface ReservationSet<T> {
	has(value: T): boolean;
}

type WorkflowRunSurfaceId = WorkflowRunSurfaceDescriptor['id'];

export interface OwningRunPlacement extends ConversationPlacementRequest {
	runId: string;
	swap: boolean;
}

export interface WorkspaceRunPlacement {
	surfaceId: WorkflowRunSurfaceId;
	windowId: WorkspaceWindowId | null;
}

export interface WorkspaceRunSwap {
	source: WorkspaceRunPlacement & { windowId: WorkspaceWindowId };
	destination: { surfaceId: ChatViewSurfaceId; windowId: WorkspaceWindowId };
	displacedChatId: string;
}

export function findWorkspaceRunPlacement(
	snapshot: WorkspaceLayoutSnapshot,
	runId: string,
): WorkspaceRunPlacement | null {
	const surface = snapshot.surfaces[workflowRunSurface(runId).id];
	if (!isWorkflowRunSurface(surface)) return null;
	return {
		surfaceId: surface.id,
		windowId: windowIdOfSurface(snapshot.desktopRoot, surface.id),
	};
}

export function resolveWorkspaceRunSwap(
	snapshot: WorkspaceLayoutSnapshot,
	runId: string,
	windowId: WorkspaceWindowId,
): WorkspaceRunSwap | null {
	const placement = findWorkspaceRunPlacement(snapshot, runId);
	const sourceWindowId = placement?.windowId;
	if (!placement || !sourceWindowId || sourceWindowId === windowId) return null;
	const displaced = resolveDisplacedWindowChat(snapshot, windowId);
	if (!displaced) return null;
	return {
		source: { ...placement, windowId: sourceWindowId },
		destination: { surfaceId: displaced.surfaceId, windowId: displaced.windowId },
		displacedChatId: displaced.displacedChatId,
	};
}

interface WorkspaceRunPlacementServiceDeps {
	layout: WorkspaceLayoutReader;
	surfaceReservations: ReservationSet<string>;
	windowReservations: ReservationSet<WorkspaceWindowId>;
	isMobile(): boolean;
	cancelBeforeInertTransition(): void;
	focusSurface(surfaceId: string): Promise<void>;
	resolveWindowId(
		snapshot: WorkspaceLayoutSnapshot,
		preferredWindowId: WorkspaceWindowId | null | undefined,
	): WorkspaceWindowId;
	commit(mutations: WorkspaceMutationPlan): Promise<boolean>;
	commitWithPresentationTarget(
		mutations: WorkspaceMutationPlan,
		resolveTarget: () => string | null,
		options?: WorkspaceCommitOptions,
	): Promise<boolean>;
	prepareChatSurfaceTransfer(transfer: ChatSurfaceTransfer): WorkspacePublication | null;
	returnStackForTransient(surfaceId: string): readonly MobileReturnTarget[];
	present(surfaceId: string): void;
}

export class WorkspaceRunPlacementService {
	constructor(private readonly deps: WorkspaceRunPlacementServiceDeps) {}

	async openWorkflowSurface(
		surface: WorkflowSurfaceDescriptor,
		windowId: WorkspaceWindowId,
	): Promise<void> {
		if (this.deps.surfaceReservations.has(surface.id)) return;
		const snapshot = this.deps.layout.snapshot;
		const existing = snapshot.surfaces[surface.id] !== undefined;
		const mobileOnly = snapshot.mobileOnlySurfaceIds.includes(surface.id);
		if (existing && !isWorkflowRunSurface(surface) && !this.deps.isMobile() && !mobileOnly) {
			return this.deps.focusSurface(surface.id);
		}
		this.deps.cancelBeforeInertTransition();
		const current = this.deps.isMobile()
			? await this.deps.commit((latest) => this.#mobilePresentationMutations(latest, surface))
			: await this.#presentInWindow(surface, windowId);
		if (current && this.deps.layout.surface(surface.id)) this.deps.present(surface.id);
	}

	async openOwningRun(request: OwningRunPlacement): Promise<WorkflowRunSurfaceId | null> {
		const { runId, sourceChatId, windowId, mobile, swap } = request;
		const surface = workflowRunSurface(runId);
		const validate = conversationPlacementGuard(() => this.deps.isMobile(), request);
		try {
			if (mobile) return await this.#showOnMobile(surface, validate);
			return await this.#placeInWindow(surface, windowId, swap ? sourceChatId : null, validate);
		} catch (error) {
			if (error instanceof StaleConversationPlacement) return null;
			throw error;
		}
	}

	async #presentInWindow(
		surface: WorkflowSurfaceDescriptor,
		windowId: WorkspaceWindowId,
	): Promise<boolean> {
		return this.deps.commit((latest) => {
			const target = this.deps.resolveWindowId(latest, windowId);
			if (this.deps.windowReservations.has(target)) return [];
			return this.#presentationMutations(latest, surface, target);
		});
	}

	async #showOnMobile(
		surface: WorkflowRunSurfaceDescriptor,
		validate: (latest: WorkspaceLayoutSnapshot) => void,
	): Promise<WorkflowRunSurfaceId> {
		return this.#commitPresentation(surface, (latest) => {
			validate(latest);
			if (this.deps.surfaceReservations.has(surface.id)) return [];
			return this.#mobilePresentationMutations(latest, surface);
		});
	}

	#mobilePresentationMutations(
		latest: WorkspaceLayoutSnapshot,
		surface: WorkflowSurfaceDescriptor,
	): WorkspaceLayoutMutation[] {
		const mutations: WorkspaceLayoutMutation[] = latest.surfaces[surface.id]
			? []
			: [{ type: 'register-surface', surface }];
		mutations.push({
			type: 'set-mobile-presentation',
			activeId: surface.id,
			returnStack: this.deps.returnStackForTransient(surface.id),
		});
		return mutations;
	}

	async #placeInWindow(
		surface: WorkflowRunSurfaceDescriptor,
		windowId: WorkspaceWindowId,
		expectedDisplacedChatId: string | null,
		validate: (latest: WorkspaceLayoutSnapshot) => void,
	): Promise<WorkflowRunSurfaceId> {
		let transferPublication: WorkspacePublication | null = null;
		return this.#commitPresentation(
			surface,
			(latest) => {
				transferPublication = null;
				validate(latest);
				const swap =
					expectedDisplacedChatId === null
						? null
						: resolveWorkspaceRunSwap(latest, surface.runId, windowId);
				if (
					swap &&
					swap.displacedChatId === expectedDisplacedChatId &&
					!this.#isReserved(swap.source) &&
					!this.#isReserved(swap.destination)
				) {
					transferPublication = this.deps.prepareChatSurfaceTransfer({
						sourceSurfaceId: swap.destination.surfaceId,
						destinationSurfaceId: chatViewSurfaceId(swap.source.windowId),
						chatId: swap.displacedChatId,
					});
					return [
						{
							type: 'swap-window-conversations',
							firstWindowId: swap.source.windowId,
							secondWindowId: windowId,
						},
					];
				}
				if (
					this.deps.windowReservations.has(windowId) ||
					this.deps.surfaceReservations.has(surface.id)
				) {
					return [];
				}
				return this.#presentationMutations(latest, surface, windowId);
			},
			{ publication: deferredChatSurfaceTransferPublication(() => transferPublication) },
		);
	}

	async #commitPresentation(
		surface: WorkflowRunSurfaceDescriptor,
		mutations: WorkspaceMutationPlan,
		options?: WorkspaceCommitOptions,
	): Promise<WorkflowRunSurfaceId> {
		const current = await this.deps.commitWithPresentationTarget(
			mutations,
			() => surface.id,
			options,
		);
		if (current && this.deps.layout.surface(surface.id)) this.deps.present(surface.id);
		return surface.id;
	}

	#presentationMutations(
		latest: WorkspaceLayoutSnapshot,
		surface: WorkflowSurfaceDescriptor,
		target: WorkspaceWindowId,
	): WorkspaceLayoutMutation[] {
		if (!latest.surfaces[surface.id]) {
			if (isTargetConversationReserved(latest, surface, target, this.deps.surfaceReservations)) {
				return [];
			}
			return [
				{ type: 'register-surface', surface, windowId: target },
				{ type: 'activate-window-tab', windowId: target, surfaceId: surface.id },
			];
		}
		if (!isWorkflowRunSurface(surface)) {
			return [{ type: 'move-tab', surfaceId: surface.id, destinationWindowId: target }];
		}
		const owner = windowIdOfSurface(latest.desktopRoot, surface.id);
		if (!owner) {
			return isTargetConversationReserved(latest, surface, target, this.deps.surfaceReservations)
				? []
				: [{ type: 'move-tab', surfaceId: surface.id, destinationWindowId: target }];
		}
		if (this.deps.windowReservations.has(owner) || this.deps.surfaceReservations.has(surface.id)) {
			return [];
		}
		return [{ type: 'activate-window-tab', windowId: owner, surfaceId: surface.id }];
	}

	#isReserved(placement: { surfaceId: string; windowId: WorkspaceWindowId }): boolean {
		return (
			this.deps.surfaceReservations.has(placement.surfaceId) ||
			this.deps.windowReservations.has(placement.windowId)
		);
	}
}
