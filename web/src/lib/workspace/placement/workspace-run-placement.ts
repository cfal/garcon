import { planInWindow, planInNewWindow, planOnMobile } from './placement-plans.js';
import type { ConversationPlacementContext } from './placement-context.js';
import * as m from '$lib/paraglide/messages.js';
import {
	isWorkflowRunSurface,
	workflowRunSurface,
	type WorkflowRunSurfaceDescriptor,
	type WorkspaceLayoutMutation,
	type WorkspaceLayoutSnapshot,
	type WorkspacePartitionId,
	type WorkspaceWindowEdge,
	type WorkspaceWindowId,
} from '../surface-types.js';
import { windowIdOfSurface, windowNodeById } from '../window-tree.js';
import {
	StaleConversationPlacement,
	type ConversationContent,
	type ConversationPlacementRequest,
	conversationPlacementGuard,
	conversationSwapMutation,
	conversationSwapPublication,
	isTargetConversationReserved,
	resolveExpectedConversationSwap,
} from '../workspace-conversation-slot.js';
import {
	deferredChatSurfaceTransferPublication,
} from '../chat-surface-transfer.js';
import type { WorkspacePublication } from '../workspace-commit.js';
import { requireWorkspaceSplitAdmission } from '../workspace-split-blocked-error.js';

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

export class WorkspaceRunPlacementService {
	constructor(private readonly deps: ConversationPlacementContext) {}

	async openWorkflowSurface(
		surface: WorkflowRunSurfaceDescriptor,
		windowId: WorkspaceWindowId,
	): Promise<void> {
		if (this.deps.isSurfaceReserved(surface.id)) return;
		this.deps.cancelDrag();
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
						this.deps.isWindowReserved(windowId) ||
						this.deps.isSurfaceReserved(surface.id)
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
		const { newWindowId, partitionId } = this.deps.newWindowIds();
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
		if (this.deps.isSurfaceReserved(surface.id)) return [];
		if (this.deps.isMobile()) return this.#mobilePresentationMutations(latest, surface);

		const existing = this.#existingRunPlan(latest, surface);
		if (existing) return existing.mutations;
		if (
			!windowNodeById(latest.desktopRoot, windowId) ||
			this.deps.isWindowReserved(windowId)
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
		surface: WorkflowRunSurfaceDescriptor,
		windowId: WorkspaceWindowId,
	): Promise<boolean> {
		return this.deps.commit((latest) => {
			const target = this.deps.resolveWindow(latest, windowId);
			if (this.deps.isWindowReserved(target)) return [];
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
				if (this.deps.isSurfaceReserved(surface.id)) return [];
				return this.#mobilePresentationMutations(latest, surface);
			},
			() => surface.id,
		);
		if (current) this.#presentPlaced(surface);
		return surface.id;
	}

	#existingRunPlan(
		latest: WorkspaceLayoutSnapshot,
		surface: WorkflowRunSurfaceDescriptor,
	): ConversationPlacementPlan | null {
		if (!latest.surfaces[surface.id]) return null;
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
		if (this.deps.isSurfaceReserved(surface.id)) return NO_PLACEMENT;
		if (this.deps.isMobile()) {
			return {
				destination: this.deps.resolveWindow(latest, targetWindowId),
				mutations: this.#mobilePresentationMutations(latest, surface),
			};
		}
		const existing = this.#existingRunPlan(latest, surface);
		if (existing) return existing;
		const anchor = targetWindowId
			? windowNodeById(latest.desktopRoot, targetWindowId)?.id
			: this.deps.resolveWindow(latest, undefined);
		if (!anchor || this.deps.isWindowReserved(anchor)) return NO_PLACEMENT;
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
			mutations: planInNewWindow(surface, anchor, edge, { newWindowId, partitionId }),
		};
	}

	#mobilePresentationMutations(
		latest: WorkspaceLayoutSnapshot,
		surface: WorkflowRunSurfaceDescriptor,
	): WorkspaceLayoutMutation[] {
		return planOnMobile(latest, surface, this.deps.returnStackForTransient(surface));
	}

	#presentPlaced(surface: WorkflowRunSurfaceDescriptor): void {
		if (this.deps.layout.surface(surface.id)) this.deps.present(surface.id);
	}

	#presentationMutations(
		latest: WorkspaceLayoutSnapshot,
		surface: WorkflowRunSurfaceDescriptor,
		target: WorkspaceWindowId,
	): readonly WorkspaceLayoutMutation[] {
		const existing = this.#existingRunPlan(latest, surface);
		return existing?.mutations ?? this.#placeInTarget(latest, surface, target);
	}

	#placeInTarget(
		latest: WorkspaceLayoutSnapshot,
		surface: WorkflowRunSurfaceDescriptor,
		target: WorkspaceWindowId,
	): WorkspaceLayoutMutation[] {
		if (isTargetConversationReserved(latest, surface, target, this.deps.isSurfaceReserved)) {
			return [];
		}
		if (latest.surfaces[surface.id]) {
			return [{ type: 'move-tab', surfaceId: surface.id, destinationWindowId: target }];
		}
		return planInWindow(surface, target);
	}

	#isReserved(placement: { surfaceId: string; windowId: WorkspaceWindowId }): boolean {
		return (
			this.deps.isSurfaceReserved(placement.surfaceId) ||
			this.deps.isWindowReserved(placement.windowId)
		);
	}
}
