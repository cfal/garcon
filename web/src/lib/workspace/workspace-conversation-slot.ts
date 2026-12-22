import {
	chatViewSurfaceId,
	isConversationSurface,
	workflowRunSurface,
	type ChatViewSurfaceId,
	type ConversationSurfaceDescriptor,
	type WorkspaceLayoutMutation,
	type WorkspaceLayoutSnapshot,
	type WorkspaceWindowId,
	type WorkspaceWindowTabState,
} from './surface-types.js';
import { mapWindows, windowNodeById } from './window-tree.js';
import { isDesktopWindowPresented } from './visible-presentations.js';

export interface WindowConversationSlot {
	readonly surface: ConversationSurfaceDescriptor;
	readonly index: number;
	readonly isActive: boolean;
}

export function findWindowConversation(
	snapshot: WorkspaceLayoutSnapshot,
	windowId: WorkspaceWindowId,
): WindowConversationSlot | null {
	const workspaceWindow = windowNodeById(snapshot.desktopRoot, windowId);
	if (!workspaceWindow) return null;
	for (const [index, surfaceId] of workspaceWindow.tabs.order.entries()) {
		const surface = snapshot.surfaces[surfaceId];
		if (!isConversationSurface(surface)) continue;
		return { surface, index, isActive: workspaceWindow.tabs.activeId === surfaceId };
	}
	return null;
}

export function substituteWindowConversation(
	snapshot: WorkspaceLayoutSnapshot,
	windowId: WorkspaceWindowId,
	surface: ConversationSurfaceDescriptor,
): WorkspaceLayoutSnapshot {
	const slot = findWindowConversation(snapshot, windowId);
	if (!slot || slot.surface.id === surface.id) return snapshot;
	const replacedId = slot.surface.id;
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
type ConversationContent =
	| { readonly kind: 'chat'; readonly chatId: string }
	| { readonly kind: 'run'; readonly runId: string };

export function movableWindowConversation(
	snapshot: WorkspaceLayoutSnapshot,
	windowId: WorkspaceWindowId,
): { surfaceId: string; content: ConversationContent } {
	const slot = findWindowConversation(snapshot, windowId);
	if (!slot) throw new Error(`Workspace window does not contain its Chat view: ${windowId}`);
	if (slot.surface.type === 'workflow-run') {
		return { surfaceId: slot.surface.id, content: { kind: 'run', runId: slot.surface.runId } };
	}
	if (!slot.surface.chatId) throw new Error(`Workspace Chat view is empty: ${windowId}`);
	return { surfaceId: slot.surface.id, content: { kind: 'chat', chatId: slot.surface.chatId } };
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
