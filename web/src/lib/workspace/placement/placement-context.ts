import { createRandomId } from '$lib/utils/random-id.js';
import type {
	MobileReturnTarget,
	SurfaceDescriptor,
	WorkspaceLayoutReader,
	WorkspaceLayoutSnapshot,
	WorkspacePartitionId,
	WorkspaceWindowId,
} from '../surface-types.js';
import type {
	WorkspaceCommit,
	WorkspaceCommitOptions,
	WorkspacePublication,
} from '../workspace-commit.js';
import type { WorkspaceMutationPlan } from '../workspace-transition-arbiter.js';
import type { WorkspaceSplitAdmissionResolver } from '../window-geometry-policy.js';
import type { ChatSurfaceTransfer } from '../chat-surface-transfer.js';
import { collectWindowNodes, windowNodeById } from '../window-tree.js';

export interface PlacementContext {
	readonly layout: WorkspaceLayoutReader;
	isMobile(): boolean;
	isSurfaceReserved(id: string): boolean;
	isWindowReserved(id: WorkspaceWindowId): boolean;
	lastFocusedWindowId(): WorkspaceWindowId | null;
	resolveWindow(
		snapshot: WorkspaceLayoutSnapshot,
		preferred: WorkspaceWindowId | null | undefined,
	): WorkspaceWindowId;
	resolveWindowOrDefault(
		snapshot: WorkspaceLayoutSnapshot,
		preferred: WorkspaceWindowId,
	): WorkspaceWindowId;
	cancelDrag(): void;
	commit: WorkspaceCommit;
	commitWithPresentationTarget(
		mutations: WorkspaceMutationPlan,
		resolveTarget: () => string | null,
		options?: WorkspaceCommitOptions,
	): Promise<boolean>;
	resolveSplitAdmission: WorkspaceSplitAdmissionResolver;
	focusSurface(surfaceId: string): Promise<void>;
	returnStackForTransient(surface: SurfaceDescriptor): readonly MobileReturnTarget[];
	present(surfaceId: string): void;
	newWindowIds: typeof newWindowIds;
}

export interface ConversationPlacementContext extends PlacementContext {
	prepareChatSurfaceTransfer(transfer: ChatSurfaceTransfer): WorkspacePublication | null;
}

export function createPlacementContext(
	ports: Omit<PlacementContext, 'resolveWindow' | 'resolveWindowOrDefault' | 'newWindowIds'>,
): PlacementContext {
	function resolve(
		snapshot: WorkspaceLayoutSnapshot,
		...choices: (WorkspaceWindowId | null | undefined)[]
	) {
		for (const id of choices) {
			if (id && windowNodeById(snapshot.desktopRoot, id) && !ports.isWindowReserved(id)) return id;
		}
		const first = collectWindowNodes(snapshot.desktopRoot).find(
			(node) => !ports.isWindowReserved(node.id),
		);
		if (!first) throw new Error('Workspace has no destination window');
		return first.id;
	}
	return {
		...ports,
		resolveWindow: (snapshot, preferred) =>
			resolve(snapshot, preferred, ports.lastFocusedWindowId()),
		resolveWindowOrDefault: (snapshot, preferred) =>
			resolve(snapshot, preferred, ports.layout.defaultWindowId),
		newWindowIds,
	};
}

export function newWindowId(): WorkspaceWindowId {
	return `window-${createRandomId()}`;
}

export function newTilePartitionId(): WorkspacePartitionId {
	return `partition-tile-${createRandomId()}`;
}

export function newWindowIds() {
	return {
		newWindowId: newWindowId(),
		partitionId: `partition-${createRandomId()}` as WorkspacePartitionId,
	};
}
