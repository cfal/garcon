import {
	chatViewSurfaceId,
	isConversationSurface,
	workflowRunSurface,
	type ChatViewSurfaceId,
	type ConversationSurfaceDescriptor,
	type SurfaceDescriptor,
	type WorkspaceLayoutMutation,
	type WorkspaceLayoutSnapshot,
	type WorkspaceWindowId,
	type WorkspaceWindowTabState,
} from './surface-types.js';
import { collectWindowNodes, mapWindows, windowNodeById } from './window-tree.js';
import { isDesktopWindowPresented } from './visible-presentations.js';
import type { ChatSurfaceTransfer } from './chat-surface-transfer.js';
import { combineWorkspacePublications, type WorkspacePublication } from './workspace-commit.js';

type ConversationLayout = Pick<WorkspaceLayoutSnapshot, 'desktopRoot' | 'surfaces'>;

export function findConversationInTabs(
	snapshot: Pick<WorkspaceLayoutSnapshot, 'surfaces'>,
	tabsOrder: readonly string[],
): ConversationSurfaceDescriptor | null {
	for (const surfaceId of tabsOrder) {
		const surface = snapshot.surfaces[surfaceId];
		if (isConversationSurface(surface)) return surface;
	}
	return null;
}

export function findWindowConversation(
	snapshot: ConversationLayout,
	windowId: WorkspaceWindowId,
): ConversationSurfaceDescriptor | null {
	const workspaceWindow = windowNodeById(snapshot.desktopRoot, windowId);
	return workspaceWindow ? findConversationInTabs(snapshot, workspaceWindow.tabs.order) : null;
}

export function isTargetConversationReserved(
	snapshot: WorkspaceLayoutSnapshot,
	surface: SurfaceDescriptor,
	windowId: WorkspaceWindowId,
	surfaceReservations: { has(value: string): boolean },
): boolean {
	if (!isConversationSurface(surface)) return false;
	const conversation = findWindowConversation(snapshot, windowId);
	return (
		conversation !== null &&
		conversation.id !== surface.id &&
		surfaceReservations.has(conversation.id)
	);
}

export function substituteWindowConversation(
	snapshot: WorkspaceLayoutSnapshot,
	windowId: WorkspaceWindowId,
	outgoingId: string | null,
	surface: ConversationSurfaceDescriptor,
): WorkspaceLayoutSnapshot {
	if (!outgoingId || outgoingId === surface.id) return snapshot;
	const replacedId = outgoingId;
	const replaceId = (id: string): string => (id === replacedId ? surface.id : id);
	const rekey = (tabs: WorkspaceWindowTabState): WorkspaceWindowTabState => ({
		order: tabs.order.map(replaceId),
		activeId: replaceId(tabs.activeId),
		mru: tabs.mru.map(replaceId),
	});
	const surfaces = { ...snapshot.surfaces };
	delete surfaces[replacedId];
	surfaces[surface.id] = surface;
	return {
		...snapshot,
		desktopRoot: mapWindows(snapshot.desktopRoot, (workspaceWindow) =>
			workspaceWindow.id === windowId
				? { ...workspaceWindow, tabs: rekey(workspaceWindow.tabs) }
				: workspaceWindow,
		),
		surfaces,
		mobileActiveSurfaceId: replaceId(snapshot.mobileActiveSurfaceId),
		mobileOnlySurfaceIds: snapshot.mobileOnlySurfaceIds.filter((id) => id !== surface.id),
		mobileReturnStack: snapshot.mobileReturnStack.map((target) => ({
			...target,
			invokerSurfaceId: replaceId(target.invokerSurfaceId),
		})),
	};
}

export class StaleConversationPlacement extends Error {}

export interface ConversationPlacementSource {
	readonly sourceSurfaceId: ChatViewSurfaceId;
	readonly sourceChatId: string;
	readonly windowId: WorkspaceWindowId;
	readonly mobile: boolean;
}

export interface ConversationPlacementRequest extends ConversationPlacementSource {
	isCurrent(): boolean;
}

export function isConversationSourcePresented(
	snapshot: WorkspaceLayoutSnapshot,
	source: ConversationPlacementSource,
): boolean {
	const surface = snapshot.surfaces[source.sourceSurfaceId];
	if (surface?.type !== 'chat' || surface.chatId !== source.sourceChatId) return false;
	if (source.mobile) return snapshot.mobileActiveSurfaceId === source.sourceSurfaceId;
	return (
		windowNodeById(snapshot.desktopRoot, source.windowId)?.tabs.activeId ===
			source.sourceSurfaceId && isDesktopWindowPresented(snapshot, source.windowId)
	);
}

export function conversationPlacementGuard(
	isMobile: () => boolean,
	request: ConversationPlacementRequest,
): (snapshot: WorkspaceLayoutSnapshot) => void {
	const { mobile } = request;
	return (snapshot) => {
		if (
			isMobile() !== mobile ||
			!isConversationSourcePresented(snapshot, request) ||
			!request.isCurrent()
		) {
			throw new StaleConversationPlacement();
		}
	};
}

export type ConversationContent =
	| { readonly kind: 'chat'; readonly chatId: string }
	| { readonly kind: 'run'; readonly runId: string };

export interface PlacedConversation {
	readonly surfaceId: string;
	readonly windowId: WorkspaceWindowId;
	readonly content: ConversationContent;
}

export interface ConversationSwap {
	readonly moved: PlacedConversation;
	readonly displaced: PlacedConversation;
}

export function conversationContentOf(
	surface: SurfaceDescriptor | null | undefined,
): ConversationContent | null {
	if (surface?.type === 'workflow-run') return { kind: 'run', runId: surface.runId };
	if (surface?.type !== 'chat' || surface.chatId === null) return null;
	return { kind: 'chat', chatId: surface.chatId };
}

export function sameConversation(left: ConversationContent, right: ConversationContent): boolean {
	if (left.kind === 'chat') return right.kind === 'chat' && right.chatId === left.chatId;
	return right.kind === 'run' && right.runId === left.runId;
}

export function findConversationPlacement(
	snapshot: ConversationLayout,
	content: ConversationContent,
): PlacedConversation | null {
	for (const workspaceWindow of collectWindowNodes(snapshot.desktopRoot)) {
		const conversation = findConversationInTabs(snapshot, workspaceWindow.tabs.order);
		const current = conversationContentOf(conversation);
		if (conversation && current && sameConversation(current, content)) {
			return { surfaceId: conversation.id, windowId: workspaceWindow.id, content: current };
		}
	}
	return null;
}

export function resolveDisplacedWindowConversation(
	snapshot: WorkspaceLayoutSnapshot,
	windowId: WorkspaceWindowId,
): PlacedConversation | null {
	if (!isDesktopWindowPresented(snapshot, windowId)) return null;
	const surfaceId = windowNodeById(snapshot.desktopRoot, windowId)?.tabs.activeId;
	const content = conversationContentOf(surfaceId ? snapshot.surfaces[surfaceId] : null);
	if (!surfaceId || !content) return null;
	return { surfaceId, windowId, content };
}

export function resolveConversationSwap(
	snapshot: WorkspaceLayoutSnapshot,
	moved: PlacedConversation,
	windowId: WorkspaceWindowId,
): ConversationSwap | null {
	if (moved.windowId === windowId) return null;
	const displaced = resolveDisplacedWindowConversation(snapshot, windowId);
	return displaced ? { moved, displaced } : null;
}

export function resolveExpectedConversationSwap(
	snapshot: WorkspaceLayoutSnapshot,
	content: ConversationContent,
	windowId: WorkspaceWindowId,
	expectedDisplaced: ConversationContent | null,
	isAvailable: (placement: PlacedConversation) => boolean,
): ConversationSwap | null {
	if (expectedDisplaced === null) return null;
	const moved = findConversationPlacement(snapshot, content);
	if (!moved || !isAvailable(moved)) return null;
	const swap = resolveConversationSwap(snapshot, moved, windowId);
	if (!swap || !sameConversation(swap.displaced.content, expectedDisplaced)) return null;
	return isAvailable(swap.displaced) ? swap : null;
}

export function conversationSwapMutation(swap: ConversationSwap): WorkspaceLayoutMutation {
	return {
		type: 'swap-window-conversations',
		firstWindowId: swap.moved.windowId,
		secondWindowId: swap.displaced.windowId,
	};
}

export function conversationSwapPublication(
	swap: ConversationSwap,
	prepareChatSurfaceTransfer: (transfer: ChatSurfaceTransfer) => WorkspacePublication | null,
): WorkspacePublication {
	const transferFrom = (from: PlacedConversation, to: WorkspaceWindowId): ChatSurfaceTransfer[] =>
		from.content.kind === 'chat'
			? [
					{
						sourceSurfaceId: chatViewSurfaceId(from.windowId),
						destinationSurfaceId: chatViewSurfaceId(to),
						chatId: from.content.chatId,
					},
				]
			: [];
	const transfers = [
		...transferFrom(swap.moved, swap.displaced.windowId),
		...transferFrom(swap.displaced, swap.moved.windowId),
	];
	return combineWorkspacePublications(transfers.map(prepareChatSurfaceTransfer));
}

export function movableWindowConversation(
	snapshot: WorkspaceLayoutSnapshot,
	windowId: WorkspaceWindowId,
): { surfaceId: string; content: ConversationContent } {
	const conversation = findWindowConversation(snapshot, windowId);
	if (!conversation)
		throw new Error(`Workspace window does not contain its Chat view: ${windowId}`);
	if (conversation.type === 'workflow-run') {
		return { surfaceId: conversation.id, content: { kind: 'run', runId: conversation.runId } };
	}
	if (!conversation.chatId) throw new Error(`Workspace Chat view is empty: ${windowId}`);
	return { surfaceId: conversation.id, content: { kind: 'chat', chatId: conversation.chatId } };
}

function conversationInWindow(
	content: ConversationContent,
	windowId: WorkspaceWindowId,
): ConversationSurfaceDescriptor {
	return content.kind === 'chat'
		? { id: chatViewSurfaceId(windowId), type: 'chat', chatId: content.chatId }
		: workflowRunSurface(content.runId);
}

export function swapWindowConversations(
	snapshot: WorkspaceLayoutSnapshot,
	mutation: Extract<WorkspaceLayoutMutation, { type: 'swap-window-conversations' }>,
): WorkspaceLayoutSnapshot {
	const first = movableWindowConversation(snapshot, mutation.firstWindowId);
	const second = movableWindowConversation(snapshot, mutation.secondWindowId);
	if (first.surfaceId === second.surfaceId) {
		throw new Error('Conversation swaps require distinct windows');
	}
	const firstIncoming = conversationInWindow(second.content, mutation.firstWindowId);
	const secondIncoming = conversationInWindow(first.content, mutation.secondWindowId);
	const tabId = (id: string): string => {
		if (id === first.surfaceId) return firstIncoming.id;
		if (id === second.surfaceId) return secondIncoming.id;
		return id;
	};
	const relocatedReferenceId = (id: string): string =>
		id === first.surfaceId && firstIncoming.id !== first.surfaceId
			? secondIncoming.id
			: id === second.surfaceId && secondIncoming.id !== second.surfaceId
				? firstIncoming.id
				: id;
	const swapTabs = (tabs: WorkspaceWindowTabState): WorkspaceWindowTabState => {
		const order = tabs.order.map(tabId);
		const activeId = tabId(tabs.activeId);
		const mru = tabs.mru.map(tabId);
		return order.every((id, index) => id === tabs.order[index]) &&
			activeId === tabs.activeId &&
			mru.every((id, index) => id === tabs.mru[index])
			? tabs
			: { order, activeId, mru };
	};
	const swappedTabs = new Map<WorkspaceWindowId, WorkspaceWindowTabState>();
	for (const windowId of [mutation.firstWindowId, mutation.secondWindowId]) {
		const workspaceWindow = windowNodeById(snapshot.desktopRoot, windowId);
		if (!workspaceWindow) continue;
		const tabs = swapTabs(workspaceWindow.tabs);
		if (tabs !== workspaceWindow.tabs) swappedTabs.set(windowId, tabs);
	}
	const surfaces = { ...snapshot.surfaces };
	delete surfaces[first.surfaceId];
	delete surfaces[second.surfaceId];
	surfaces[firstIncoming.id] = firstIncoming;
	surfaces[secondIncoming.id] = secondIncoming;
	return {
		...snapshot,
		desktopRoot:
			swappedTabs.size === 0
				? snapshot.desktopRoot
				: mapWindows(snapshot.desktopRoot, (workspaceWindow) => {
						const tabs = swappedTabs.get(workspaceWindow.id);
						return tabs ? { ...workspaceWindow, tabs } : workspaceWindow;
					}),
		surfaces,
		mobileActiveSurfaceId: relocatedReferenceId(snapshot.mobileActiveSurfaceId),
		mobileReturnStack: snapshot.mobileReturnStack.map((target) => ({
			...target,
			invokerSurfaceId: relocatedReferenceId(target.invokerSurfaceId),
		})),
	};
}
