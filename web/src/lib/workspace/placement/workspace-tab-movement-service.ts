import type { PlacementContext } from './placement-context.js';
import {
	chatViewSurfaceId,
	type WorkspaceLayoutSnapshot,
	type WorkspaceWindowEdge,
	type WorkspaceWindowId,
} from '../surface-types.js';
import { windowIdOfSurface, windowNodeById } from '../window-tree.js';
import {
	findWindowConversation,
	isTargetConversationReserved,
} from '../workspace-conversation-slot.js';
import type { WorkspacePublication } from '../workspace-commit.js';
import {
	deferredChatSurfaceTransferPublication,
	type ChatSurfaceTransfer,
	type ChatSurfaceTransferPort,
} from '../chat-surface-transfer.js';
import {
	workspaceWindowsToPrune,
	type WorkspaceHostSize,
} from '../window-geometry-policy.js';
import { requireWorkspaceSplitAdmission } from '../workspace-split-blocked-error.js';

interface WorkspaceTabMovementServiceDeps extends PlacementContext {
	cancelPendingWindowPointerInteraction(): void;
	currentWindowId(): WorkspaceWindowId;
}

export class WorkspaceTabMovementService {
	#chatSurfaceTransferPort: ChatSurfaceTransferPort | null = null;

	constructor(private readonly deps: WorkspaceTabMovementServiceDeps) {}

	#cancelDrag(): void {
		this.deps.cancelDrag();
		this.deps.cancelPendingWindowPointerInteraction();
	}

	registerChatSurfaceTransferPort(port: ChatSurfaceTransferPort): () => void {
		if (this.#chatSurfaceTransferPort && this.#chatSurfaceTransferPort !== port) {
			throw new Error('A Chat surface transfer port is already registered');
		}
		this.#chatSurfaceTransferPort = port;
		return () => {
			if (this.#chatSurfaceTransferPort === port) this.#chatSurfaceTransferPort = null;
		};
	}

	prepareChatSurfaceTransfer(transfer: ChatSurfaceTransfer): WorkspacePublication | null {
		return this.#chatSurfaceTransferPort?.prepareChatSurfaceTransfer(transfer) ?? null;
	}

	async fitToHost(getHostSize: () => WorkspaceHostSize | null): Promise<boolean> {
		const sourcesFor = (snapshot: WorkspaceLayoutSnapshot) =>
			this.deps.isMobile() || snapshot.fullscreenWindowId
				? []
				: workspaceWindowsToPrune(snapshot.desktopRoot, getHostSize(), this.deps.currentWindowId());
		if (sourcesFor(this.deps.layout.snapshot).length === 0) return true;
		this.#cancelDrag();
		let deferred = false;
		let transferPublication: WorkspacePublication | null = null;
		await this.deps.commitWithPresentationTarget(
			(latest) => {
				transferPublication = null;
				const sourceIds = sourcesFor(latest);
				if (sourceIds.length === 0) return [];
				const destinationWindowId = this.deps.currentWindowId();
				const affectedIds = [...sourceIds, destinationWindowId];
				if (
					affectedIds.some(
						(id) =>
							this.deps.isWindowReserved(id) ||
							windowNodeById(latest.desktopRoot, id)?.tabs.order.some((surfaceId) =>
								this.deps.isSurfaceReserved(surfaceId),
							),
					)
				) {
					deferred = true;
					return [];
				}
				const destinationSurfaceId = chatViewSurfaceId(destinationWindowId);
				if (!findWindowConversation(latest, destinationWindowId)) {
					const sourceConversation = sourceIds
						.map((id) => findWindowConversation(latest, id))
						.find((surface) => surface !== null);
					const sourceChat = sourceConversation?.type === 'chat' ? sourceConversation : null;
					if (sourceChat?.chatId) {
						if (this.deps.isSurfaceReserved(destinationSurfaceId)) {
							deferred = true;
							return [];
						}
						transferPublication =
							this.#chatSurfaceTransferPort?.prepareChatSurfaceTransfer({
								sourceSurfaceId: sourceChat.id,
								destinationSurfaceId,
								chatId: sourceChat.chatId,
							}) ?? null;
					}
				}
				return sourceIds.map((sourceWindowId) => ({
					type: 'merge-window' as const,
					sourceWindowId,
					destinationWindowId,
				}));
			},
			() => null,
			{
				publication: deferredChatSurfaceTransferPublication(() => transferPublication),
			},
		);
		return !deferred;
	}

	async moveToWindow(
		surfaceId: string,
		destinationWindowId: WorkspaceWindowId,
		index?: number,
	): Promise<void> {
		if (this.deps.isMobile()) return;
		const initialSourceWindowId = windowIdOfSurface(
			this.deps.layout.snapshot.desktopRoot,
			surfaceId,
		);
		if (
			this.deps.isSurfaceReserved(surfaceId) ||
			(initialSourceWindowId !== null && this.deps.isWindowReserved(initialSourceWindowId)) ||
			this.deps.isWindowReserved(destinationWindowId)
		) {
			return;
		}
		this.#cancelDrag();
		let movedSurfaceId: string | null = null;
		let transferPublication: WorkspacePublication | null = null;
		const current = await this.deps.commitWithPresentationTarget(
			(latest) => {
				const surface = latest.surfaces[surfaceId];
				const sourceWindowId = windowIdOfSurface(latest.desktopRoot, surfaceId);
				if (
					!surface ||
					!sourceWindowId ||
					!windowNodeById(latest.desktopRoot, destinationWindowId) ||
					this.deps.isSurfaceReserved(surfaceId) ||
					this.deps.isWindowReserved(sourceWindowId) ||
					this.deps.isWindowReserved(destinationWindowId)
				) {
					return [];
				}
				if (
					isTargetConversationReserved(
						latest,
						surface,
						destinationWindowId,
						this.deps.isSurfaceReserved,
					)
				) {
					return [];
				}
				if (surface.type === 'chat' && sourceWindowId !== destinationWindowId) {
					const destinationSurfaceId = chatViewSurfaceId(destinationWindowId);
					if (!surface.chatId || this.deps.isSurfaceReserved(destinationSurfaceId)) return [];
					movedSurfaceId = destinationSurfaceId;
					transferPublication =
						this.#chatSurfaceTransferPort?.prepareChatSurfaceTransfer({
							sourceSurfaceId: surface.id,
							destinationSurfaceId,
							chatId: surface.chatId,
						}) ?? null;
					return [
						{
							type: 'move-chat-to-window',
							sourceWindowId,
							destinationWindowId,
							index,
						},
					];
				}
				movedSurfaceId = surfaceId;
				return [{ type: 'move-tab', surfaceId, destinationWindowId, index }];
			},
			() => movedSurfaceId,
			{
				publication: deferredChatSurfaceTransferPublication(() => transferPublication),
			},
		);
		if (current && movedSurfaceId && this.deps.layout.surface(movedSurfaceId)) {
			this.deps.present(movedSurfaceId);
		}
	}

	async moveToNewWindow(
		surfaceId: string,
		targetWindowId: WorkspaceWindowId,
		edge: WorkspaceWindowEdge,
	): Promise<void> {
		if (this.deps.isMobile()) return;
		const initialSourceWindowId = windowIdOfSurface(
			this.deps.layout.snapshot.desktopRoot,
			surfaceId,
		);
		if (
			this.deps.isSurfaceReserved(surfaceId) ||
			(initialSourceWindowId !== null && this.deps.isWindowReserved(initialSourceWindowId)) ||
			this.deps.isWindowReserved(targetWindowId)
		) {
			return;
		}
		this.#cancelDrag();
		const { newWindowId, partitionId } = this.deps.newWindowIds();
		let movedSurfaceId: string | null = null;
		let transferPublication: WorkspacePublication | null = null;
		const current = await this.deps.commitWithPresentationTarget(
			(latest) => {
				const surface = latest.surfaces[surfaceId];
				const sourceWindowId = windowIdOfSurface(latest.desktopRoot, surfaceId);
				if (
					!surface ||
					!sourceWindowId ||
					!windowNodeById(latest.desktopRoot, targetWindowId) ||
					this.deps.isSurfaceReserved(surfaceId) ||
					this.deps.isWindowReserved(sourceWindowId) ||
					this.deps.isWindowReserved(targetWindowId)
				) {
					return [];
				}
				const sourceWindow = windowNodeById(latest.desktopRoot, sourceWindowId);
				if (sourceWindowId === targetWindowId && sourceWindow?.tabs.order.length === 1) {
					return [];
				}
				let movingChatId: string | null = null;
				if (surface.type === 'chat') {
					movingChatId = surface.chatId;
					if (!movingChatId) return [];
				}
				if (
					!requireWorkspaceSplitAdmission(this.deps.resolveSplitAdmission, latest, {
						targetWindowId,
						edge,
						movingSurfaceId: surfaceId,
					})
				) {
					return [];
				}
				if (surface.type === 'chat' && movingChatId) {
					const destinationSurfaceId = chatViewSurfaceId(newWindowId);
					movedSurfaceId = destinationSurfaceId;
					transferPublication =
						this.#chatSurfaceTransferPort?.prepareChatSurfaceTransfer({
							sourceSurfaceId: surface.id,
							destinationSurfaceId,
							chatId: movingChatId,
						}) ?? null;
				} else {
					movedSurfaceId = surfaceId;
				}
				return [
					{
						type: 'move-tab-to-new-window',
						surfaceId,
						targetWindowId,
						edge,
						newWindowId,
						partitionId,
					},
				];
			},
			() => movedSurfaceId,
			{
				publication: deferredChatSurfaceTransferPublication(() => transferPublication),
			},
		);
		if (current && movedSurfaceId && this.deps.layout.surface(movedSurfaceId)) {
			this.deps.present(movedSurfaceId);
		}
	}
}
