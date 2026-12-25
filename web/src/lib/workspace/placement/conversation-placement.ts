import {
	chatPolicy,
	runPolicy,
	conversationPolicy,
	type ConversationSurfaceId,
	type ConversationPolicy,
} from './conversation-policies.js';
import * as m from '$lib/paraglide/messages.js';
import {
	newTilePartitionId,
	type ConversationPlacementContext,
	type newWindowIds,
} from './placement-context.js';
import type { ForkOpenPlacementPreference } from '../preference-definitions.js';
import {
	chatViewSurfaceId,
	type ChatViewSurfaceId,
	type WorkspaceLayoutMutation,
	type WorkspaceLayoutSnapshot,
	type WorkflowRunSurfaceDescriptor,
	type WorkspaceWindowEdge,
	type WorkspaceWindowId,
} from '../surface-types.js';
import type { WorkspaceCommitOptions, WorkspacePublication } from '../workspace-commit.js';
import { deferredChatSurfaceTransferPublication } from '../chat-surface-transfer.js';
import type { WorkspaceHostSize, WorkspaceWindowsFitResolver } from '../window-geometry-policy.js';
import { planChatTiles } from '../workspace-chat-tiling.js';
import { requireWorkspaceSplitAdmission } from '../workspace-split-blocked-error.js';
import {
	balanceWindowRow,
	collectWindowNodes,
	computeWindowRects,
	windowNodeById,
} from '../window-tree.js';
import { reduceWorkspaceLayout } from '../workspace-layout.svelte.js';
import {
	StaleConversationPlacement,
	type ConversationPlacementRequest,
	type ConversationContent,
	conversationPlacementGuard,
	conversationSwapMutation,
	conversationSwapPublication,
	findConversationPlacement,
	resolveExpectedConversationSwap,
} from '../workspace-conversation-slot.js';

export interface WorkspaceChatPlacement {
	surfaceId: ChatViewSurfaceId;
	windowId: WorkspaceWindowId;
}

export function findWorkspaceChatPlacement(
	snapshot: Pick<WorkspaceLayoutSnapshot, 'desktopRoot' | 'surfaces'>,
	chatId: string,
): WorkspaceChatPlacement | null {
	const placement = findConversationPlacement(snapshot, { kind: 'chat', chatId });
	if (!placement) return null;
	return { surfaceId: chatViewSurfaceId(placement.windowId), windowId: placement.windowId };
}

export interface RelatedConversationRequest extends ConversationPlacementRequest {
	readonly target: ConversationContent;
	readonly swap: boolean;
}

interface ConversationPlacementDeps extends ConversationPlacementContext {
	windowsFitHost: WorkspaceWindowsFitResolver;
}

type OpenChatInNewWindowMutation = Extract<
	WorkspaceLayoutMutation,
	{ type: 'open-chat-in-new-window' }
>;

interface Destination {
	readonly windowId: WorkspaceWindowId;
	readonly surfaceId: ConversationSurfaceId;
}

interface PlacementPlan {
	readonly destination: Destination | null;
	readonly mutations: readonly WorkspaceLayoutMutation[];
}

const NO_PLACEMENT: PlacementPlan = { destination: null, mutations: [] };

export class ConversationPlacementService {
	constructor(private readonly deps: ConversationPlacementDeps) {}

	async tileChats(
		chatIds: readonly string[],
		getHostSize: () => WorkspaceHostSize | null,
	): Promise<number> {
		if (!chatIds.length) return 0;
		let tiled = 0;
		const policy = chatPolicy(this.deps, chatIds[0]);
		await this.#commitPlacement(policy, (latest) => {
			if (this.deps.isMobile()) {
				tiled = 1;
				const existing = this.#existing(latest, policy);
				if (existing) return existing;
				const windowId = this.deps.resolveWindow(latest, this.deps.lastFocusedWindowId());
				return this.#place(latest, policy, windowId);
			}
			for (const window of collectWindowNodes(latest.desktopRoot)) {
				if (
					this.deps.isWindowReserved(window.id) ||
					window.tabs.order.some((id) => this.deps.isSurfaceReserved(id))
				) {
					throw new Error(m.workspace_tile_busy());
				}
			}
			const rows = planChatTiles(latest, chatIds, getHostSize());
			const tiles = rows.flat();
			tiled = tiles.length;
			const focusedId = this.deps.lastFocusedWindowId();
			const focusedWindow = focusedId && windowNodeById(latest.desktopRoot, focusedId);
			const active = focusedWindow && latest.surfaces[focusedWindow.tabs.activeId];
			const focusedTile =
				active?.type === 'chat'
					? tiles.find((tile) => tile.windowId === focusedId && tile.chatId === active.chatId)
					: null;
			const { windowId } = focusedTile ?? tiles.find((tile) => tile.chatId === chatIds[0])!;
			return {
				destination: { windowId, surfaceId: chatViewSurfaceId(windowId) },
				mutations: [{ type: 'tile-chats', partitionId: newTilePartitionId(), rows }],
			};
		});
		return tiled;
	}

	async showInCurrentWindow(
		chatId: string,
		intended: WorkspaceWindowId,
	): Promise<ChatViewSurfaceId> {
		const policy = chatPolicy(this.deps, chatId);
		const destination = await this.#commitPlacement(
			policy,
			(latest) =>
				this.#existing(latest, policy) ??
				this.#place(latest, policy, this.#currentWindow(latest, intended)),
		);
		return chatViewSurfaceId(destination.windowId);
	}

	#currentWindow(latest: WorkspaceLayoutSnapshot, intended: WorkspaceWindowId) {
		return windowNodeById(latest.desktopRoot, intended)
			? intended
			: this.deps.resolveWindow(latest, this.deps.lastFocusedWindowId());
	}

	async openRun(surface: WorkflowRunSurfaceDescriptor, windowId: WorkspaceWindowId): Promise<void> {
		if (this.deps.isSurfaceReserved(surface.id)) return;
		const policy = runPolicy(this.deps, surface.runId);
		this.deps.cancelDrag();
		const current = this.deps.isMobile()
			? await this.deps.commit((latest) => policy.transient(latest))
			: await this.deps.commit((latest) => {
					const target = this.deps.resolveWindow(latest, windowId);
					if (this.deps.isWindowReserved(target)) return [];
					return (this.#existing(latest, policy) ?? this.#place(latest, policy, target)).mutations;
				});
		if (current) policy.present(surface.id);
	}

	showInWindow(
		target: Extract<ConversationContent, { kind: 'chat' }>,
		windowId: WorkspaceWindowId,
	): Promise<ChatViewSurfaceId>;
	showInWindow(
		target: ConversationContent,
		windowId: WorkspaceWindowId,
	): Promise<ConversationSurfaceId>;
	showInWindow(target: ConversationContent, windowId: WorkspaceWindowId) {
		return this.#placeInWindow(target, windowId, null);
	}

	swapIntoWindow(
		target: ConversationContent,
		windowId: WorkspaceWindowId,
		displaced: ConversationContent,
	) {
		return this.#placeInWindow(target, windowId, displaced);
	}

	async openRelated(request: RelatedConversationRequest): Promise<ConversationSurfaceId | null> {
		const { target, windowId, sourceChatId, swap } = request;
		try {
			return await this.#placeInWindow(
				target,
				windowId,
				swap ? { kind: 'chat', chatId: sourceChatId } : null,
				request,
			);
		} catch (error) {
			if (error instanceof StaleConversationPlacement) return null;
			throw error;
		}
	}

	async #placeInWindow(
		target: ConversationContent,
		windowId: WorkspaceWindowId,
		displaced: ConversationContent | null,
		related?: RelatedConversationRequest,
	): Promise<ConversationSurfaceId> {
		const policy = conversationPolicy(this.deps, target);
		const validate = related && conversationPlacementGuard(() => this.deps.isMobile(), related);
		let publication: WorkspacePublication | null = null;
		const destination = await this.#commitPlacement(
			policy,
			(latest) => {
				publication = null;
				validate?.(latest);
				const mobile = this.deps.isMobile();
				const swap = resolveExpectedConversationSwap(
					latest,
					target,
					windowId,
					mobile ? null : displaced,
					(placement) => this.#isAvailable(placement),
				);
				if (swap) {
					publication = conversationSwapPublication(swap, this.deps.prepareChatSurfaceTransfer);
					return {
						destination: { surfaceId: policy.surfaceId(windowId), windowId },
						mutations: [conversationSwapMutation(swap)],
					};
				}
				if (policy.reservedBeforeReuse?.(mobile ? undefined : related?.windowId))
					return NO_PLACEMENT;
				if (mobile && policy.transient)
					return {
						destination: { windowId, surfaceId: policy.surfaceId(windowId) },
						mutations: policy.transient(latest),
					};
				const existing = this.#existing(latest, policy);
				if (existing) return existing;
				const destinationId = related && mobile ? this.#currentWindow(latest, windowId) : windowId;
				if (!windowNodeById(latest.desktopRoot, destinationId)) return NO_PLACEMENT;
				return this.#place(latest, policy, destinationId);
			},
			{ publication: deferredChatSurfaceTransferPublication(() => publication) },
			related && policy.refusedRelatedId
				? { windowId, surfaceId: policy.refusedRelatedId }
				: undefined,
		);
		return destination.surfaceId;
	}

	async openInNewWindow(
		target: ConversationContent,
		targetWindowId?: WorkspaceWindowId,
		edge: WorkspaceWindowEdge = 'right',
	): Promise<WorkspaceWindowId> {
		const policy = conversationPolicy(this.deps, target);
		const ids = this.deps.newWindowIds();
		const destination = await this.#commitPlacement(policy, (latest) => {
			if (policy.reservedBeforeReuse?.()) return NO_PLACEMENT;
			if (this.deps.isMobile() && policy.transient) {
				const windowId = this.deps.resolveWindow(latest, targetWindowId);
				return {
					destination: { windowId, surfaceId: policy.surfaceId(windowId) },
					mutations: policy.transient(latest),
				};
			}
			return (
				this.#existing(latest, policy) ??
				this.#newWindowPlan(latest, policy, targetWindowId, edge, ids)
			);
		});
		return destination.windowId;
	}

	async openFork(
		chatId: string,
		sourceChatId: string,
		placement: ForkOpenPlacementPreference,
	): Promise<ChatViewSurfaceId> {
		const policy = chatPolicy(this.deps, chatId);
		const { newWindowId, partitionId } = this.deps.newWindowIds();
		const destination = await this.#commitPlacement(policy, (latest) => {
			const existing = this.#existing(latest, policy);
			if (existing) return existing;
			const anchorWindowId = this.deps.resolveWindow(
				latest,
				findWorkspaceChatPlacement(latest, sourceChatId)?.windowId ??
					this.deps.lastFocusedWindowId(),
			);
			if (this.deps.isMobile()) return this.#place(latest, policy, anchorWindowId);
			if (this.deps.isWindowReserved(anchorWindowId)) {
				return NO_PLACEMENT;
			}
			const opening = this.#forkWindowMutations(latest, placement, {
				type: 'open-chat-in-new-window',
				chatId,
				targetWindowId: anchorWindowId,
				edge: 'right',
				newWindowId,
				partitionId,
			});
			if (opening) {
				return {
					destination: { surfaceId: chatViewSurfaceId(newWindowId), windowId: newWindowId },
					mutations: opening,
				};
			}
			const replacement = this.#place(latest, policy, anchorWindowId);
			if (!replacement.destination) return replacement;
			return {
				...replacement,
				mutations: [
					...replacement.mutations,
					{ type: 'activate-window-tab', ...replacement.destination },
				],
			};
		});
		return chatViewSurfaceId(destination.windowId);
	}

	async openBeside(
		chatId: string,
		targetWindowId?: WorkspaceWindowId,
		edge: WorkspaceWindowEdge = 'right',
	): Promise<WorkspaceWindowId> {
		const policy = chatPolicy(this.deps, chatId);
		const { newWindowId, partitionId } = this.deps.newWindowIds();
		let transferPublication: WorkspacePublication | null = null;
		const destination = await this.#commitPlacement(
			policy,
			(latest) => {
				transferPublication = null;
				const placement = findWorkspaceChatPlacement(latest, chatId);
				if (!placement) {
					return this.#newWindowPlan(latest, policy, targetWindowId, edge, {
						newWindowId,
						partitionId,
					});
				}
				if (this.deps.isMobile()) return this.#existing(latest, policy)!;
				const requestedAnchor = targetWindowId ?? this.deps.lastFocusedWindowId();
				if (requestedAnchor && requestedAnchor !== placement.windowId) {
					return this.#existing(latest, policy)!;
				}
				const anchorWindowId = this.deps.resolveWindow(
					latest,
					targetWindowId ?? this.deps.lastFocusedWindowId(),
				);
				const sourceWindow = windowNodeById(latest.desktopRoot, placement.windowId);
				if (!sourceWindow || !this.#isAvailable(placement)) {
					return NO_PLACEMENT;
				}
				if (placement.windowId !== anchorWindowId || sourceWindow.tabs.order.length === 1) {
					return this.#existing(latest, policy)!;
				}
				if (
					!requireWorkspaceSplitAdmission(this.deps.resolveSplitAdmission, latest, {
						targetWindowId: anchorWindowId,
						edge,
						movingSurfaceId: placement.surfaceId,
					})
				) {
					return NO_PLACEMENT;
				}
				const destinationSurfaceId = chatViewSurfaceId(newWindowId);
				transferPublication = this.deps.prepareChatSurfaceTransfer({
					sourceSurfaceId: placement.surfaceId,
					destinationSurfaceId,
					chatId,
				});
				return {
					destination: { surfaceId: destinationSurfaceId, windowId: newWindowId },
					mutations: [
						{
							type: 'move-tab-to-new-window',
							surfaceId: placement.surfaceId,
							targetWindowId: anchorWindowId,
							edge,
							newWindowId,
							partitionId,
						},
					],
				};
			},
			{
				publication: deferredChatSurfaceTransferPublication(() => transferPublication),
			},
		);
		return destination.windowId;
	}

	#newWindowPlan(
		latest: WorkspaceLayoutSnapshot,
		policy: ConversationPolicy,
		targetWindowId: WorkspaceWindowId | undefined,
		edge: WorkspaceWindowEdge,
		ids: ReturnType<typeof newWindowIds>,
	): PlacementPlan {
		const anchor = policy.anchor(latest, targetWindowId);
		if (!anchor || this.deps.isWindowReserved(anchor)) return NO_PLACEMENT;
		if (this.deps.isMobile()) return this.#place(latest, policy, anchor);
		if (
			!requireWorkspaceSplitAdmission(this.deps.resolveSplitAdmission, latest, {
				targetWindowId: anchor,
				edge,
			})
		)
			return NO_PLACEMENT;
		return {
			destination: { surfaceId: policy.surfaceId(ids.newWindowId), windowId: ids.newWindowId },
			mutations: policy.split(anchor, edge, ids),
		};
	}

	#existing(snapshot: WorkspaceLayoutSnapshot, policy: ConversationPolicy): PlacementPlan | null {
		const placement = findConversationPlacement(snapshot, policy.content);
		if (!placement) return null;
		if (!this.#isAvailable(placement)) return NO_PLACEMENT;
		const { windowId } = placement;
		const surfaceId = policy.surfaceId(windowId);
		return this.#windowPlan(policy, { windowId, surfaceId }, [
			{ type: 'activate-window-tab', windowId, surfaceId },
		]);
	}

	#place(
		snapshot: WorkspaceLayoutSnapshot,
		policy: ConversationPolicy,
		windowId: WorkspaceWindowId,
	): PlacementPlan {
		if (this.deps.isWindowReserved(windowId)) return NO_PLACEMENT;
		return this.#windowPlan(
			policy,
			{ surfaceId: policy.surfaceId(windowId), windowId },
			policy.place(snapshot, windowId),
		);
	}

	#windowPlan(
		policy: ConversationPolicy,
		destination: Destination,
		mutations: WorkspaceLayoutMutation[],
	): PlacementPlan {
		if (!mutations.length) return NO_PLACEMENT;
		if (!policy.transient && this.deps.isMobile()) {
			mutations.push({
				type: 'set-mobile-presentation',
				activeId: destination.surfaceId,
				returnStack: [],
			});
		}
		return { destination, mutations };
	}

	async #commitPlacement(
		policy: ConversationPolicy,
		resolvePlan: (snapshot: WorkspaceLayoutSnapshot) => PlacementPlan,
		options?: WorkspaceCommitOptions,
		refusedRelated?: Destination,
	): Promise<Destination> {
		let plan: PlacementPlan = NO_PLACEMENT;
		const current = await this.deps.commitWithPresentationTarget(
			(latest) => {
				plan = resolvePlan(latest);
				return plan.mutations;
			},
			() =>
				plan.destination?.surfaceId ??
				(this.deps.isMobile() ? refusedRelated?.surfaceId : null) ??
				null,
			options,
		);
		const destination = plan.destination ?? refusedRelated;
		if (!destination) throw new Error(m.workspace_open_failed());
		if (current) policy.present(destination.surfaceId);
		return destination;
	}

	#forkWindowMutations(
		latest: WorkspaceLayoutSnapshot,
		placement: ForkOpenPlacementPreference,
		beside: OpenChatInNewWindowMutation,
	): WorkspaceLayoutMutation[] | null {
		if (placement === 'replace') return null;
		const admission = (edge: WorkspaceWindowEdge) =>
			this.deps.resolveSplitAdmission(latest, { targetWindowId: beside.targetWindowId, edge });
		if (placement !== 'split-below') {
			const besideAdmission = admission('right');
			if (besideAdmission?.allowed) return [beside];
			if (besideAdmission?.reason === 'too-small') {
				const ratios = this.#balancedRowRatios(latest, beside);
				if (ratios) return [beside, ...ratios];
			}
			if (placement === 'split-right') return null;
		}
		return admission('bottom')?.allowed ? [{ ...beside, edge: 'bottom' }] : null;
	}

	#balancedRowRatios(
		latest: WorkspaceLayoutSnapshot,
		opening: OpenChatInNewWindowMutation,
	): WorkspaceLayoutMutation[] | null {
		const opened = reduceWorkspaceLayout(latest, [opening]).desktopRoot;
		const balanced = balanceWindowRow(opened, opening.newWindowId);
		if (!balanced || balanced.columnCount < 3) return null;
		if (!this.deps.windowsFitHost(balanced.root, balanced.windowIds)) return null;
		const openedRatios = new Map(
			computeWindowRects(opened).partitions.map(({ partition }) => [partition.id, partition.ratio]),
		);
		return computeWindowRects(balanced.root)
			.partitions.filter(({ partition }) => openedRatios.get(partition.id) !== partition.ratio)
			.map(({ partition }) => ({
				type: 'set-partition-ratio',
				partitionId: partition.id,
				ratio: partition.ratio,
			}));
	}

	async clearDeletedChat(chatId: string): Promise<void> {
		await this.deps.commit((latest) =>
			collectWindowNodes(latest.desktopRoot).flatMap((workspaceWindow) => {
				const surfaceId = chatViewSurfaceId(workspaceWindow.id);
				const surface = latest.surfaces[surfaceId];
				return surface?.type === 'chat' && surface.chatId === chatId
					? [{ type: 'set-window-chat' as const, windowId: workspaceWindow.id, chatId: null }]
					: [];
			}),
		);
	}

	#isAvailable(placement: { surfaceId: string; windowId: WorkspaceWindowId }): boolean {
		return (
			!this.deps.isWindowReserved(placement.windowId) &&
			!this.deps.isSurfaceReserved(placement.surfaceId)
		);
	}
}
