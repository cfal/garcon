import * as m from '$lib/paraglide/messages.js';
import { createRandomId } from '$lib/utils/random-id.js';
import {
	isWorkflowRunSurface,
	workflowRunSurface,
	type MobileReturnTarget,
	type SurfaceDescriptor,
	type WorkflowRunSurfaceDescriptor,
	type WorkflowSurfaceDescriptor,
	type WorkspaceLayoutMutation,
	type WorkspaceLayoutReader,
	type WorkspaceLayoutSnapshot,
	type WorkspacePartitionId,
	type WorkspaceWindowEdge,
	type WorkspaceWindowId,
} from './surface-types.js';
import { windowIdOfSurface, windowNodeById } from './window-tree.js';
import {
	StaleConversationPlacement,
	type ConversationContent,
	type ConversationPlacementRequest,
	conversationPlacementGuard,
	conversationSwapMutation,
	conversationSwapPublication,
	isTargetConversationReserved,
	resolveExpectedConversationSwap,
} from './workspace-conversation-slot.js';
import {
	deferredChatSurfaceTransferPublication,
	type ChatSurfaceTransfer,
} from './chat-surface-transfer.js';
import type { WorkspaceCommitOptions, WorkspacePublication } from './workspace-commit.js';
import type { WorkspaceMutationPlan } from './workspace-transition-arbiter.js';
import type { WorkspaceSplitAdmissionResolver } from './window-geometry-policy.js';
import { requireWorkspaceSplitAdmission } from './workspace-split-blocked-error.js';

interface ReservationSet<T> {
	has(value: T): boolean;
}

type WorkflowRunSurfaceId = WorkflowRunSurfaceDescriptor['id'];

interface ConversationPlacementPlan {
	readonly destination: WorkspaceWindowId | null;
	readonly mutations: readonly WorkspaceLayoutMutation[];
}

const NO_PLACEMENT: ConversationPlacementPlan = { destination: null, mutations: [] };

export interface OwningRunPlacement extends ConversationPlacementRequest {
	runId: string;
	swap: boolean;
}

export interface WorkspaceRunPlacement {
	surfaceId: WorkflowRunSurfaceId;
	windowId: WorkspaceWindowId | null;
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
	resolveSplitAdmission: WorkspaceSplitAdmissionResolver;
	returnStackForTransient(surface: SurfaceDescriptor): readonly MobileReturnTarget[];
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
		if (current) this.#presentPlaced(surface);
	}

	async openOwningRun(request: OwningRunPlacement): Promise<WorkflowRunSurfaceId | null> {
		const { runId, sourceChatId, windowId, mobile, swap } = request;
		const surface = workflowRunSurface(runId);
		const validate = conversationPlacementGuard(() => this.deps.isMobile(), request);
		try {
			if (mobile) return await this.#showOnMobile(surface, validate);
			const { current } = await this.#commitInWindow(
				surface,
				windowId,
				swap ? { kind: 'chat', chatId: sourceChatId } : null,
				(latest) => {
					if (
						this.deps.windowReservations.has(windowId) ||
						this.deps.surfaceReservations.has(surface.id)
					) {
						return [];
					}
					return this.#presentationMutations(latest, surface, windowId);
				},
				validate,
			);
			if (current) this.#presentPlaced(surface);
			return surface.id;
		} catch (error) {
			if (error instanceof StaleConversationPlacement) return null;
			throw error;
		}
	}

	showInWindow(runId: string, windowId: WorkspaceWindowId): Promise<WorkflowRunSurfaceId> {
		return this.#dropInWindow(workflowRunSurface(runId), windowId, null);
	}

	swapIntoWindow(
		runId: string,
		windowId: WorkspaceWindowId,
		expectedDisplaced: ConversationContent,
	): Promise<WorkflowRunSurfaceId> {
		return this.#dropInWindow(workflowRunSurface(runId), windowId, expectedDisplaced);
	}

	async openInNewWindow(
		runId: string,
		targetWindowId?: WorkspaceWindowId,
		edge: WorkspaceWindowEdge = 'right',
	): Promise<WorkspaceWindowId> {
		const surface = workflowRunSurface(runId);
		const newWindowId = `window-${createRandomId()}` as WorkspaceWindowId;
		const partitionId = `partition-${createRandomId()}` as WorkspacePartitionId;
		let plan: ConversationPlacementPlan = NO_PLACEMENT;
		const current = await this.deps.commitWithPresentationTarget(
			(latest) => {
				plan = this.#newWindowPlan(latest, surface, targetWindowId, edge, newWindowId, partitionId);
				return plan.mutations;
			},
			() => (plan.destination ? surface.id : null),
		);
		if (!plan.destination) throw new Error(m.workspace_open_failed());
		if (current) this.#presentPlaced(surface);
		return plan.destination;
	}

	async #dropInWindow(
		surface: WorkflowRunSurfaceDescriptor,
		windowId: WorkspaceWindowId,
		expectedDisplaced: ConversationContent | null,
	): Promise<WorkflowRunSurfaceId> {
		const { current, placed } = await this.#commitInWindow(
			surface,
			windowId,
			expectedDisplaced,
			(latest) => this.#dropPlacement(latest, surface, windowId),
		);
		if (!placed) throw new Error(m.workspace_open_failed());
		if (current) this.#presentPlaced(surface);
		return surface.id;
	}

	#dropPlacement(
		latest: WorkspaceLayoutSnapshot,
		surface: WorkflowRunSurfaceDescriptor,
		windowId: WorkspaceWindowId,
	): readonly WorkspaceLayoutMutation[] {
		if (this.deps.surfaceReservations.has(surface.id)) return [];
		if (this.deps.isMobile()) return this.#mobilePresentationMutations(latest, surface);

		const existing = this.#existingRunPlan(latest, surface);
		if (existing) return existing.mutations;
		if (
			!windowNodeById(latest.desktopRoot, windowId) ||
			this.deps.windowReservations.has(windowId)
		) {
			return [];
		}
		return this.#placeInTarget(latest, surface, windowId);
	}

	async #commitInWindow(
		surface: WorkflowRunSurfaceDescriptor,
		windowId: WorkspaceWindowId,
		expectedDisplaced: ConversationContent | null,
		fallback: (latest: WorkspaceLayoutSnapshot) => readonly WorkspaceLayoutMutation[],
		validate?: (latest: WorkspaceLayoutSnapshot) => void,
	): Promise<{ current: boolean; placed: boolean }> {
		let publication: WorkspacePublication | null = null;
		let placed = false;
		const current = await this.deps.commitWithPresentationTarget(
			(latest) => {
				validate?.(latest);
				const swap = resolveExpectedConversationSwap(
					latest,
					{ kind: 'run', runId: surface.runId },
					windowId,
					this.deps.isMobile() ? null : expectedDisplaced,
					(placement) => !this.#isReserved(placement),
				);
				publication = swap
					? conversationSwapPublication(swap, this.deps.prepareChatSurfaceTransfer)
					: null;
				const mutations = swap ? [conversationSwapMutation(swap)] : fallback(latest);
				placed = mutations.length > 0;
				return mutations;
			},
			() => (placed ? surface.id : null),
			{ publication: deferredChatSurfaceTransferPublication(() => publication) },
		);
		return { current, placed };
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
		const current = await this.deps.commitWithPresentationTarget(
			(latest) => {
				validate(latest);
				if (this.deps.surfaceReservations.has(surface.id)) return [];
				return this.#mobilePresentationMutations(latest, surface);
			},
			() => surface.id,
		);
		if (current) this.#presentPlaced(surface);
		return surface.id;
	}

	#existingRunPlan(
		latest: WorkspaceLayoutSnapshot,
		surface: WorkflowSurfaceDescriptor,
	): ConversationPlacementPlan | null {
		if (!isWorkflowRunSurface(surface) || !latest.surfaces[surface.id]) return null;
		const owner = windowIdOfSurface(latest.desktopRoot, surface.id);
		if (!owner) return null;
		if (this.#isReserved({ windowId: owner, surfaceId: surface.id })) return NO_PLACEMENT;
		return {
			destination: owner,
			mutations: [{ type: 'activate-window-tab', windowId: owner, surfaceId: surface.id }],
		};
	}

	#newWindowPlan(
		latest: WorkspaceLayoutSnapshot,
		surface: WorkflowRunSurfaceDescriptor,
		targetWindowId: WorkspaceWindowId | undefined,
		edge: WorkspaceWindowEdge,
		newWindowId: WorkspaceWindowId,
		partitionId: WorkspacePartitionId,
	): ConversationPlacementPlan {
		if (this.deps.surfaceReservations.has(surface.id)) return NO_PLACEMENT;
		if (this.deps.isMobile()) {
			return {
				destination: this.deps.resolveWindowId(latest, targetWindowId),
				mutations: this.#mobilePresentationMutations(latest, surface),
			};
		}
		const existing = this.#existingRunPlan(latest, surface);
		if (existing) return existing;
		const anchor = targetWindowId
			? windowNodeById(latest.desktopRoot, targetWindowId)?.id
			: this.deps.resolveWindowId(latest, undefined);
		if (!anchor || this.deps.windowReservations.has(anchor)) return NO_PLACEMENT;
		if (
			!requireWorkspaceSplitAdmission(this.deps.resolveSplitAdmission, latest, {
				targetWindowId: anchor,
				edge,
			})
		) {
			return NO_PLACEMENT;
		}
		return {
			destination: newWindowId,
			mutations: [
				{
					type: 'register-surface-in-new-window',
					surface,
					targetWindowId: anchor,
					edge,
					newWindowId,
					partitionId,
				},
			],
		};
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
			returnStack: this.deps.returnStackForTransient(surface),
		});
		return mutations;
	}

	#presentPlaced(surface: WorkflowSurfaceDescriptor): void {
		if (this.deps.layout.surface(surface.id)) this.deps.present(surface.id);
	}

	#presentationMutations(
		latest: WorkspaceLayoutSnapshot,
		surface: WorkflowSurfaceDescriptor,
		target: WorkspaceWindowId,
	): readonly WorkspaceLayoutMutation[] {
		const existing = this.#existingRunPlan(latest, surface);
		return existing?.mutations ?? this.#placeInTarget(latest, surface, target);
	}

	#placeInTarget(
		latest: WorkspaceLayoutSnapshot,
		surface: WorkflowSurfaceDescriptor,
		target: WorkspaceWindowId,
	): WorkspaceLayoutMutation[] {
		if (isTargetConversationReserved(latest, surface, target, this.deps.surfaceReservations)) {
			return [];
		}
		if (latest.surfaces[surface.id]) {
			return [{ type: 'move-tab', surfaceId: surface.id, destinationWindowId: target }];
		}
		return [
			{ type: 'register-surface', surface, windowId: target },
			{ type: 'activate-window-tab', windowId: target, surfaceId: surface.id },
		];
	}

	#isReserved(placement: { surfaceId: string; windowId: WorkspaceWindowId }): boolean {
		return (
			this.deps.surfaceReservations.has(placement.surfaceId) ||
			this.deps.windowReservations.has(placement.windowId)
		);
	}
}
