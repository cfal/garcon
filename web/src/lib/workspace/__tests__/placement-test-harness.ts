import { newWindowIds, type ConversationPlacementContext } from '../placement/placement-context.js';
import { vi } from 'vitest';
import type { ChatSurfaceTransfer } from '../chat-surface-transfer.js';
import type { WorkspaceCommitOptions, WorkspacePublication } from '../workspace-commit.js';
import { reduceWorkspaceLayout } from '../workspace-layout.svelte.js';
import {
	type WorkspaceLayoutMutation,
	type WorkspaceLayoutReader,
	type WorkspaceLayoutSnapshot,
	type WorkspaceWindowId,
} from '../surface-types.js';
import type { WorkspaceMutationPlan } from '../workspace-transition-arbiter.js';
import { collectWindowNodes } from '../window-tree.js';
import type { WorkspaceSplitAdmissionResolver } from '../window-geometry-policy.js';

export interface PlacementHarnessOptions {
	readonly initial: WorkspaceLayoutSnapshot;
	readonly mobile?: boolean;
	readonly failPublication?: boolean;
	readonly resolveSplitAdmission?: WorkspaceSplitAdmissionResolver;
}

export function createPlacementHarness(options: PlacementHarnessOptions) {
	let snapshot = options.initial;
	let mobile = options.mobile ?? false;
	const transfers: ChatSurfaceTransfer[] = [];
	const present = vi.fn();
	const presentationTargets: (string | null)[] = [];
	const applyPlan = (plan: WorkspaceMutationPlan, publication?: WorkspacePublication) => {
		const mutations = typeof plan === 'function' ? plan(snapshot) : plan;
		publication?.publish();
		if (options.failPublication) {
			publication?.rollback();
			throw new Error('Layout publication failed');
		}
		snapshot = reduceWorkspaceLayout(snapshot, mutations);
	};
	const layout: WorkspaceLayoutReader = {
		revision: 0,
		get snapshot() {
			return snapshot;
		},
		get defaultWindowId() {
			return collectWindowNodes(snapshot.desktopRoot)[0].id;
		},
		get defaultActiveId() {
			return collectWindowNodes(snapshot.desktopRoot)[0].tabs.activeId;
		},
		surface: (surfaceId) => snapshot.surfaces[surfaceId] ?? null,
	};
	const surfaceReservations = new Set<string>();
	const windowReservations = new Set<WorkspaceWindowId>();
	const context = {
		newWindowIds,
		resolveWindowOrDefault: () => layout.defaultWindowId,
		isSurfaceReserved: (id) => surfaceReservations.has(id),
		isWindowReserved: (id) => windowReservations.has(id),
		layout,
		isMobile: () => mobile,
		lastFocusedWindowId: () => 'window-main' as WorkspaceWindowId,
		cancelDrag: vi.fn(),
		focusSurface: vi.fn(async (_surfaceId: string) => {}),
		resolveWindow: (
			_snapshot: WorkspaceLayoutSnapshot,
			preferred: WorkspaceWindowId | null | undefined,
		) => preferred ?? 'window-main',
		commit: async (plan: WorkspaceMutationPlan) => {
			applyPlan(plan);
			return true;
		},
		commitWithPresentationTarget: async (
			plan: WorkspaceMutationPlan,
			resolveTarget: () => string | null,
			commitOptions?: WorkspaceCommitOptions,
		) => {
			applyPlan(plan, commitOptions?.publication);
			presentationTargets.push(resolveTarget());
			return true;
		},
		prepareChatSurfaceTransfer: vi.fn(
			(transfer: ChatSurfaceTransfer): WorkspacePublication | null => {
				transfers.push(transfer);
				return null;
			},
		),
		returnStackForTransient: () => snapshot.mobileReturnStack,
		present,
		resolveSplitAdmission:
			options.resolveSplitAdmission ??
			(() => {
				throw new Error('Unexpected split');
			}),
	} satisfies ConversationPlacementContext;
	const deps = {
		...context,
		surfaceReservations,
		windowReservations,
		windowsFitHost: () => {
			throw new Error('Unexpected measurement');
		},
	};
	return {
		deps,
		present,
		transfers,
		presentationTargets,
		get snapshot() {
			return snapshot;
		},
		publish(mutations: readonly WorkspaceLayoutMutation[]) {
			snapshot = reduceWorkspaceLayout(snapshot, mutations);
		},
		setMobile(value: boolean) {
			mobile = value;
		},
	};
}
