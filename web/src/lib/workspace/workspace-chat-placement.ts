import * as m from '$lib/paraglide/messages.js';
import { createRandomId } from '$lib/utils/random-id.js';
import type { ForkOpenPlacementPreference } from '$lib/stores/local-settings.svelte.js';
import {
	chatViewSurfaceId,
	type ChatViewSurfaceId,
	type WorkspaceLayoutMutation,
	type WorkspaceLayoutSnapshot,
	type WorkspacePartitionId,
	type WorkspaceWindowEdge,
	type WorkspaceWindowId,
} from './surface-types.js';
import type { WorkspaceCommitOptions, WorkspacePublication } from './workspace-commit.js';
import {
	deferredChatSurfaceTransferPublication,
	type ChatSurfaceTransfer,
} from './chat-surface-transfer.js';
import type { WorkspaceMutationPlan } from './workspace-transition-arbiter.js';
import type {
	WorkspaceHostSize,
	WorkspaceWindowsFitResolver,
	WorkspaceSplitAdmissionResolver,
} from './window-geometry-policy.js';
import { planChatTiles } from './workspace-chat-tiling.js';
import { requireWorkspaceSplitAdmission } from './workspace-split-blocked-error.js';
import {
	balanceWindowRow,
	collectWindowNodes,
	computeWindowRects,
	windowNodeById,
} from './window-tree.js';
import { reduceWorkspaceLayout } from './workspace-layout.svelte.js';
import { isDesktopWindowPresented } from './visible-presentations.js';

export interface WorkspaceChatPlacement {
	surfaceId: ChatViewSurfaceId;
	windowId: WorkspaceWindowId;
}

export function findWorkspaceChatPlacement(
	snapshot: Pick<WorkspaceLayoutSnapshot, 'desktopRoot' | 'surfaces'>,
	chatId: string,
): WorkspaceChatPlacement | null {
	for (const workspaceWindow of collectWindowNodes(snapshot.desktopRoot)) {
		for (const surfaceId of workspaceWindow.tabs.order) {
			const surface = snapshot.surfaces[surfaceId];
			if (surface?.type !== 'chat' || surface.chatId !== chatId) continue;
			return { surfaceId: surface.id, windowId: workspaceWindow.id };
		}
	}
	return null;
}

interface ReservationSet<T> {
	has(value: T): boolean;
}

export function resolveWorkspaceChatSwap(
	snapshot: WorkspaceLayoutSnapshot,
	chatId: string,
	windowId: WorkspaceWindowId,
): {
	source: WorkspaceChatPlacement;
	destination: WorkspaceChatPlacement;
	displacedChatId: string;
} | null {
	const source = findWorkspaceChatPlacement(snapshot, chatId);
	if (!source || source.windowId === windowId || !isDesktopWindowPresented(snapshot, windowId))
		return null;
	const destinationWindow = windowNodeById(snapshot.desktopRoot, windowId);
	const surfaceId = chatViewSurfaceId(windowId);
	const surface = snapshot.surfaces[surfaceId];
	if (destinationWindow?.tabs.activeId !== surfaceId || surface?.type !== 'chat' || !surface.chatId)
		return null;
	return { source, destination: { surfaceId, windowId }, displacedChatId: surface.chatId };
}

class StaleDelegatePlacement extends Error {}

export interface DelegatePlacement {
	sourceSurfaceId: ChatViewSurfaceId;
	mobile: boolean;
	targetChatId: string;
	sourceChatId: string;
	windowId: WorkspaceWindowId;
	swap: boolean;
	isCurrent(): boolean;
}

interface WorkspaceChatPlacementServiceDeps {
	surfaceReservations: ReservationSet<string>;
	windowReservations: ReservationSet<WorkspaceWindowId>;
	isMobile(): boolean;
	lastFocusedWindowId(): WorkspaceWindowId | null;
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
	windowsFitHost: WorkspaceWindowsFitResolver;
	present(surfaceId: string): void;
}

type OpenChatInNewWindowMutation = Extract<
	WorkspaceLayoutMutation,
	{ type: 'open-chat-in-new-window' }
>;

interface WorkspaceChatPlacementPlan {
	destination: WorkspaceChatPlacement | null;
	mutations: readonly WorkspaceLayoutMutation[];
}

export class WorkspaceChatPlacementService {
	constructor(private readonly deps: WorkspaceChatPlacementServiceDeps) {}

	async tileChats(
		chatIds: readonly string[],
		getHostSize: () => WorkspaceHostSize | null,
	): Promise<number> {
		if (!chatIds.length) return 0;
		let tiled = 0;
		await this.#commitPlacement((latest) => {
			if (this.deps.isMobile()) {
				tiled = 1;
				const firstChatId = chatIds[0];
				const existing = this.#existingPlacementPlan(latest, firstChatId);
				if (existing) return existing;
				const windowId = this.deps.resolveWindowId(latest, this.deps.lastFocusedWindowId());
				return this.#setWindowChatPlan(windowId, firstChatId);
			}
			for (const window of collectWindowNodes(latest.desktopRoot)) {
				if (
					this.deps.windowReservations.has(window.id) ||
					window.tabs.order.some((id) => this.deps.surfaceReservations.has(id))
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
			const focusedTile = active?.type === 'chat'
				? tiles.find((tile) => tile.windowId === focusedId && tile.chatId === active.chatId)
				: null;
			const { windowId } = focusedTile ?? tiles.find((tile) => tile.chatId === chatIds[0])!;
			return {
				destination: { windowId, surfaceId: chatViewSurfaceId(windowId) },
				mutations: [{ type: 'tile-chats', partitionId: `partition-tile-${createRandomId()}`, rows }],
			};
		});
		return tiled;
	}

	showInCurrentWindow(
		chatId: string,
		intendedWindowId: WorkspaceWindowId,
	): Promise<ChatViewSurfaceId> {
		return this.#show(chatId, (latest) => this.#currentWindow(latest, intendedWindowId));
	}

	#currentWindow(latest: WorkspaceLayoutSnapshot, intendedWindowId: WorkspaceWindowId) {
		return windowNodeById(latest.desktopRoot, intendedWindowId)
			? intendedWindowId
			: this.deps.resolveWindowId(latest, this.deps.lastFocusedWindowId());
	}

	showInWindow(chatId: string, windowId: WorkspaceWindowId): Promise<ChatViewSurfaceId> {
		return this.#show(chatId, (latest) =>
			windowNodeById(latest.desktopRoot, windowId) ? windowId : null,
		);
	}

	swapIntoWindow(
		chatId: string,
		windowId: WorkspaceWindowId,
		expectedChatId: string,
	): Promise<ChatViewSurfaceId> {
		return this.#placeInWindow(chatId, windowId, expectedChatId);
	}

	async openDelegate(request: DelegatePlacement): Promise<ChatViewSurfaceId | null> {
		const { targetChatId, sourceChatId, windowId, mobile, swap } = request;
		const validate = (latest: WorkspaceLayoutSnapshot) => {
			const source = latest.surfaces[request.sourceSurfaceId];
			const presented = mobile
				? latest.mobileActiveSurfaceId === request.sourceSurfaceId
				: windowNodeById(latest.desktopRoot, windowId)?.tabs.activeId === request.sourceSurfaceId &&
					isDesktopWindowPresented(latest, windowId);
			if (
				this.deps.isMobile() !== mobile ||
				!presented ||
				source?.type !== 'chat' ||
				source.chatId !== sourceChatId ||
				!request.isCurrent()
			) {
				throw new StaleDelegatePlacement();
			}
		};
		try {
			if (mobile) {
				return await this.#show(
					targetChatId,
					(latest) => this.#currentWindow(latest, windowId),
					validate,
				);
			}
			return await this.#placeInWindow(targetChatId, windowId, swap ? sourceChatId : null, validate);
		} catch (error) {
			if (error instanceof StaleDelegatePlacement) return null;
			throw error;
		}
	}

	async #placeInWindow(
		chatId: string,
		windowId: WorkspaceWindowId,
		expectedChatId: string | null,
		validate?: (latest: WorkspaceLayoutSnapshot) => void,
	): Promise<ChatViewSurfaceId> {
		let publications: WorkspacePublication[] = [];
		const destination = await this.#commitPlacement(
			(latest) => {
				publications = [];
				validate?.(latest);
				const swap = this.deps.isMobile() || expectedChatId === null
					? null
					: resolveWorkspaceChatSwap(latest, chatId, windowId);
				if (
					!swap ||
					swap.displacedChatId !== expectedChatId ||
					!this.#isAvailable(swap.source) ||
					!this.#isAvailable(swap.destination)
				) {
					const existing = this.#existingPlacementPlan(latest, chatId);
					if (existing) return existing;
					if (!windowNodeById(latest.desktopRoot, windowId)) {
						return { destination: null, mutations: [] };
					}
					return this.#setWindowChatPlan(windowId, chatId);
				}
				for (const transfer of [
					{
						sourceSurfaceId: swap.source.surfaceId,
						destinationSurfaceId: swap.destination.surfaceId,
						chatId,
					},
					{
						sourceSurfaceId: swap.destination.surfaceId,
						destinationSurfaceId: swap.source.surfaceId,
						chatId: swap.displacedChatId,
					},
				]) {
					const publication = this.deps.prepareChatSurfaceTransfer(transfer);
					if (publication) publications.push(publication);
				}
				return {
					destination: swap.destination,
					mutations: [
						{
							type: 'swap-window-chats',
							firstWindowId: swap.source.windowId,
							secondWindowId: windowId,
						},
					],
				};
			},
			{
				publication: {
					publish: () => {
						for (const publication of publications) publication.publish();
					},
					rollback: () => {
						for (const publication of publications) publication.rollback();
					},
				},
			},
		);
		return destination.surfaceId;
	}

	async openInNewWindow(
		chatId: string,
		targetWindowId?: WorkspaceWindowId,
		edge: WorkspaceWindowEdge = 'right',
	): Promise<WorkspaceWindowId> {
		const newWindowId = `window-${createRandomId()}` as WorkspaceWindowId;
		const partitionId = `partition-${createRandomId()}` as WorkspacePartitionId;
		const destination = await this.#commitPlacement((latest) => {
			const existing = this.#existingPlacementPlan(latest, chatId);
			if (existing) return existing;
			return this.#newWindowPlan(latest, chatId, targetWindowId, edge, newWindowId, partitionId);
		});
		return destination.windowId;
	}

	async openFork(
		chatId: string,
		sourceChatId: string,
		placement: ForkOpenPlacementPreference,
	): Promise<ChatViewSurfaceId> {
		const newWindowId = `window-${createRandomId()}` as WorkspaceWindowId;
		const partitionId = `partition-${createRandomId()}` as WorkspacePartitionId;
		const destination = await this.#commitPlacement((latest) => {
			const existing = this.#existingPlacementPlan(latest, chatId);
			if (existing) return existing;
			const anchorWindowId = this.deps.resolveWindowId(
				latest,
				findWorkspaceChatPlacement(latest, sourceChatId)?.windowId ??
					this.deps.lastFocusedWindowId(),
			);
			if (this.deps.isMobile()) return this.#setWindowChatPlan(anchorWindowId, chatId);
			if (this.deps.windowReservations.has(anchorWindowId)) {
				return { destination: null, mutations: [] };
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
			const replacement = this.#setWindowChatPlan(anchorWindowId, chatId);
			if (!replacement.destination) return replacement;
			return {
				...replacement,
				mutations: [...replacement.mutations, ...this.#activate(replacement.destination)],
			};
		});
		return destination.surfaceId;
	}

	async openBeside(
		chatId: string,
		targetWindowId?: WorkspaceWindowId,
		edge: WorkspaceWindowEdge = 'right',
	): Promise<WorkspaceWindowId> {
		const newWindowId = `window-${createRandomId()}` as WorkspaceWindowId;
		const partitionId = `partition-${createRandomId()}` as WorkspacePartitionId;
		let transferPublication: WorkspacePublication | null = null;
		const destination = await this.#commitPlacement(
			(latest) => {
				transferPublication = null;
				const placement = findWorkspaceChatPlacement(latest, chatId);
				if (!placement) {
					return this.#newWindowPlan(
						latest,
						chatId,
						targetWindowId,
						edge,
						newWindowId,
						partitionId,
					);
				}
				if (this.deps.isMobile()) return this.#existingPlacementPlan(latest, chatId)!;
				const requestedAnchor = targetWindowId ?? this.deps.lastFocusedWindowId();
				if (requestedAnchor && requestedAnchor !== placement.windowId) {
					return this.#existingPlacementPlan(latest, chatId)!;
				}
				const anchorWindowId = this.deps.resolveWindowId(
					latest,
					targetWindowId ?? this.deps.lastFocusedWindowId(),
				);
				const sourceWindow = windowNodeById(latest.desktopRoot, placement.windowId);
				if (!sourceWindow || !this.#isAvailable(placement)) {
					return { destination: null, mutations: [] };
				}
				if (placement.windowId !== anchorWindowId || sourceWindow.tabs.order.length === 1) {
					return this.#existingPlacementPlan(latest, chatId)!;
				}
				if (
					!requireWorkspaceSplitAdmission(this.deps.resolveSplitAdmission, latest, {
						targetWindowId: anchorWindowId,
						edge,
						movingSurfaceId: placement.surfaceId,
					})
				) {
					return { destination: null, mutations: [] };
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
		chatId: string,
		targetWindowId: WorkspaceWindowId | undefined,
		edge: WorkspaceWindowEdge,
		newWindowId: WorkspaceWindowId,
		partitionId: WorkspacePartitionId,
	): WorkspaceChatPlacementPlan {
		const anchorWindowId = this.deps.resolveWindowId(
			latest,
			targetWindowId ?? this.deps.lastFocusedWindowId(),
		);
		if (this.deps.windowReservations.has(anchorWindowId)) {
			return { destination: null, mutations: [] };
		}
		if (this.deps.isMobile()) {
			const surfaceId = chatViewSurfaceId(anchorWindowId);
			if (this.deps.surfaceReservations.has(surfaceId)) {
				return { destination: null, mutations: [] };
			}
			return {
				destination: { surfaceId, windowId: anchorWindowId },
				mutations: [
					{ type: 'set-window-chat', windowId: anchorWindowId, chatId },
					{ type: 'set-mobile-presentation', activeId: surfaceId, returnStack: [] },
				],
			};
		}
		if (
			!requireWorkspaceSplitAdmission(this.deps.resolveSplitAdmission, latest, {
				targetWindowId: anchorWindowId,
				edge,
			})
		) {
			return { destination: null, mutations: [] };
		}
		const surfaceId = chatViewSurfaceId(newWindowId);
		return {
			destination: { surfaceId, windowId: newWindowId },
			mutations: [
				{
					type: 'open-chat-in-new-window',
					chatId,
					targetWindowId: anchorWindowId,
					edge,
					newWindowId,
					partitionId,
				},
			],
		};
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

	async #show(
		chatId: string,
		resolveWindow: (snapshot: WorkspaceLayoutSnapshot) => WorkspaceWindowId | null,
		validate?: (latest: WorkspaceLayoutSnapshot) => void,
	): Promise<ChatViewSurfaceId> {
		const destination = await this.#commitPlacement((latest) => {
			validate?.(latest);
			const existing = this.#existingPlacementPlan(latest, chatId);
			if (existing) return existing;
			const windowId = resolveWindow(latest);
			return windowId
				? this.#setWindowChatPlan(windowId, chatId)
				: { destination: null, mutations: [] };
		});
		return destination.surfaceId;
	}

	#setWindowChatPlan(windowId: WorkspaceWindowId, chatId: string): WorkspaceChatPlacementPlan {
		if (this.deps.windowReservations.has(windowId)) return { destination: null, mutations: [] };
		const surfaceId = chatViewSurfaceId(windowId);
		if (this.deps.surfaceReservations.has(surfaceId)) return { destination: null, mutations: [] };
		const mutations: WorkspaceLayoutMutation[] = [{ type: 'set-window-chat', windowId, chatId }];
		if (this.deps.isMobile()) {
			mutations.push({
				type: 'set-mobile-presentation',
				activeId: surfaceId,
				returnStack: [],
			});
		}
		return { destination: { surfaceId, windowId }, mutations };
	}

	async #commitPlacement(
		resolvePlan: (snapshot: WorkspaceLayoutSnapshot) => WorkspaceChatPlacementPlan,
		options?: WorkspaceCommitOptions,
	): Promise<WorkspaceChatPlacement> {
		let plan: WorkspaceChatPlacementPlan = { destination: null, mutations: [] };
		const stillCurrent = await this.deps.commitWithPresentationTarget(
			(latest) => {
				plan = resolvePlan(latest);
				return plan.mutations;
			},
			() => plan.destination?.surfaceId ?? null,
			options,
		);
		const destination = plan.destination;
		if (!destination) throw new Error(m.workspace_open_failed());
		if (stillCurrent) this.deps.present(destination.surfaceId);
		return destination;
	}

	#existingPlacementPlan(
		snapshot: WorkspaceLayoutSnapshot,
		chatId: string,
	): WorkspaceChatPlacementPlan | null {
		const placement = findWorkspaceChatPlacement(snapshot, chatId);
		if (!placement) return null;
		if (!this.#isAvailable(placement)) return { destination: null, mutations: [] };
		return { destination: placement, mutations: this.#activate(placement) };
	}

	#activate(placement: WorkspaceChatPlacement): WorkspaceLayoutMutation[] {
		const mutations: WorkspaceLayoutMutation[] = [
			{
				type: 'activate-window-tab',
				windowId: placement.windowId,
				surfaceId: placement.surfaceId,
			},
		];
		if (this.deps.isMobile()) {
			mutations.push({
				type: 'set-mobile-presentation',
				activeId: placement.surfaceId,
				returnStack: [],
			});
		}
		return mutations;
	}

	#isAvailable(placement: WorkspaceChatPlacement): boolean {
		return (
			!this.deps.windowReservations.has(placement.windowId) &&
			!this.deps.surfaceReservations.has(placement.surfaceId)
		);
	}
}
