import { tick } from 'svelte';
import { SerialQueue } from '$lib/utils/serial-queue.js';
import type { DrawerComposerSelection } from '$lib/stores/app-shell.svelte.js';
import type { WorkspaceWindowId } from '$lib/workspace/surface-types.js';
import { conversationRouteKey } from './app-shell-chat-navigation';

interface AppShellChatNavigationControllerOptions {
	readonly routeChatId: string | undefined;
	readonly selectedChatId: string | null;
	readonly isLoadingChats: boolean;
	readonly currentWindowId: WorkspaceWindowId;
	readonly focusedChatId: string | null;
	hasChat(chatId: string): boolean;
	showChatInCurrentWindow(chatId: string): Promise<unknown>;
	setSelectedChatId(chatId: string | null): void;
	navigateToChat(chatId: string): Promise<void>;
	navigateToBareRoute(): Promise<void>;
	requestComposerFocus(drawerSelection?: DrawerComposerSelection): void;
	requestSidebarRecenter(): void;
	reportOpenError(error: unknown): void;
	reportDeleteError(error: unknown): void;
}

interface DeletedChatReconciliation {
	chatId: string;
	wasSelected: boolean;
	neighborId: string | null;
	removeLocal(): void;
	clearPresentation(): Promise<void>;
}

interface RouteEcho {
	readonly key: string;
	consumed: boolean;
}

interface BareRouteNavigation {
	readonly generation: number;
	readonly holdPresentation: boolean;
}

export class AppShellChatNavigationController {
	pendingChatTarget = $state<string | null>(null);
	pendingWindowId = $state<WorkspaceWindowId | null>(null);
	pendingWorkflowRunTarget = $state<string | null>(null);
	pendingInternalRouteKey = $state<string | null>(null);

	readonly #options: AppShellChatNavigationControllerOptions;
	#generation = 0;
	#internalRouteToken = 0;
	#disposed = false;
	#bareNavigation: BareRouteNavigation | null = null;
	readonly #routeEchoes = new Set<RouteEcho>();
	readonly #routeNavigationQueue = new SerialQueue();

	constructor(options: AppShellChatNavigationControllerOptions) {
		this.#options = options;
	}

	get suppressBareRoute(): boolean {
		const bare = this.#bareNavigation;
		if (bare === null) return false;
		return bare.holdPresentation || !this.#isCurrent(bare.generation);
	}

	handleRouteChat(chatId: string | null): void {
		if (this.#disposed) return;
		if (chatId === null) {
			if (this.suppressBareRoute) return;
			if (!this.#bareNavigation) this.#cancelPendingNavigation();
			this.#options.setSelectedChatId(null);
			return;
		}
		if (this.#consumeRouteEcho(conversationRouteKey('chat', chatId))) return;
		void this.showChatInCurrentWindow(chatId, { navigate: false });
	}

	async showChatInCurrentWindow(
		chatId: string,
		options: {
			navigate: boolean;
			drawerSelection?: DrawerComposerSelection;
		},
	): Promise<void> {
		if (this.#disposed) return;
		const generation = this.#begin(chatId);
		try {
			await this.#options.showChatInCurrentWindow(chatId);
			if (!this.#isCurrent(generation)) return;
			if (this.#options.focusedChatId !== chatId) return;
			if (!this.#options.isLoadingChats && !this.#options.hasChat(chatId)) return;
			this.#options.setSelectedChatId(chatId);
			if (options.navigate) await this.#queueChatRoute(chatId, generation);
			if (this.#isCurrent(generation)) {
				this.#options.requestComposerFocus(options.drawerSelection);
				this.#options.requestSidebarRecenter();
			}
		} catch (error) {
			if (this.#isCurrent(generation)) this.#options.reportOpenError(error);
		} finally {
			this.#complete(generation);
		}
	}

	async synchronizeFocusedChat(chatId: string): Promise<void> {
		if (this.#disposed) return;
		const generation = this.#begin(chatId);
		const token = ++this.#internalRouteToken;
		this.pendingInternalRouteKey = conversationRouteKey('chat', chatId);
		try {
			this.#options.setSelectedChatId(chatId);
			await this.#queueChatRoute(chatId, generation);
			if (this.#isCurrent(generation)) this.#options.requestSidebarRecenter();
		} catch (error) {
			if (this.#isCurrent(generation)) this.#options.reportOpenError(error);
		} finally {
			this.#complete(generation);
			if (this.#internalRouteToken === token) this.pendingInternalRouteKey = null;
		}
	}

	async reconcileDeletedChat(input: DeletedChatReconciliation): Promise<void> {
		if (this.#disposed) return;
		const deletionGeneration = this.#beginDeletion(input.chatId, input.wasSelected);
		input.removeLocal();
		try {
			await input.clearPresentation();
		} catch (error) {
			if (!this.#disposed) this.#options.reportDeleteError(error);
		}

		if (!input.wasSelected || !this.#canApplyDeletionFallback(deletionGeneration)) return;
		if (input.neighborId && this.#options.hasChat(input.neighborId)) {
			await this.showChatInCurrentWindow(input.neighborId, { navigate: true });
			return;
		}

		this.#options.setSelectedChatId(null);
		try {
			await this.#options.navigateToBareRoute();
		} catch (error) {
			if (this.#isCurrent(deletionGeneration)) this.#options.reportOpenError(error);
		}
	}

	async synchronizeFocusedWorkflowRun(
		runId: string,
		navigate: (runId: string) => Promise<void>,
	): Promise<void> {
		if (this.#disposed) return;
		const generation = ++this.#generation;
		this.#clearPendingTarget();
		const token = ++this.#internalRouteToken;
		this.pendingWorkflowRunTarget = runId;
		this.pendingInternalRouteKey = conversationRouteKey('run', runId);
		try {
			await this.#queueWorkflowRunRoute(runId, generation, navigate);
			if (!this.#isCurrent(generation)) return;
			this.#options.requestSidebarRecenter();
		} catch (error) {
			if (this.#isCurrent(generation)) this.#options.reportOpenError(error);
		} finally {
			if (this.#isCurrent(generation)) this.pendingWorkflowRunTarget = null;
			if (this.#internalRouteToken === token) this.pendingInternalRouteKey = null;
		}
	}

	consumeWorkflowRunRouteEcho(runId: string): boolean {
		return this.#consumeRouteEcho(conversationRouteKey('run', runId));
	}

	hasInternalRouteEcho(route: {
		chatId: string | null | undefined;
		runId: string | null;
	}): boolean {
		if (route.runId !== null) {
			return this.#hasRouteEcho(conversationRouteKey('run', route.runId));
		}
		if (route.chatId) {
			return this.#hasRouteEcho(conversationRouteKey('chat', route.chatId));
		}
		if (route.chatId === null) {
			return this.#bareNavigation !== null;
		}
		return false;
	}

	beginExternalWorkflowRunRoute(): void {
		if (this.#disposed) return;
		this.#cancelPendingNavigation();
	}

	async vacateWorkflowRunRoute(options?: {
		readonly holdPresentation?: boolean;
	}): Promise<void> {
		if (this.#disposed) return;
		this.#cancelPendingNavigation();
		const generation = this.#generation;
		await this.#routeNavigationQueue.enqueue(async () => {
			if (!this.#isCurrent(generation)) return;
			this.#bareNavigation = {
				generation,
				holdPresentation: options?.holdPresentation ?? false,
			};
			try {
				await this.#options.navigateToBareRoute();
			} catch (error) {
				if (this.#isCurrent(generation)) this.#options.reportOpenError(error);
			} finally {
				await tick();
				this.#bareNavigation = null;
			}
		});
	}

	destroy(): void {
		this.#disposed = true;
		this.#bareNavigation = null;
		this.#cancelPendingNavigation();
		this.#routeEchoes.clear();
	}

	#begin(chatId: string): number {
		const generation = ++this.#generation;
		this.#internalRouteToken += 1;
		this.pendingInternalRouteKey = null;
		this.pendingChatTarget = chatId;
		this.pendingWindowId = this.#options.currentWindowId;
		this.pendingWorkflowRunTarget = null;
		return generation;
	}

	#beginDeletion(chatId: string, wasSelected: boolean): number {
		const pendingTargetsDeletedChat = this.pendingChatTarget === chatId;
		if (pendingTargetsDeletedChat || (wasSelected && this.pendingChatTarget === null)) {
			this.#generation += 1;
			if (pendingTargetsDeletedChat) this.#clearPendingTarget();
		}
		return this.#generation;
	}

	#canApplyDeletionFallback(generation: number): boolean {
		return (
			this.#isCurrent(generation) &&
			this.pendingChatTarget === null &&
			this.#options.selectedChatId === null
		);
	}

	#isCurrent(generation: number): boolean {
		return !this.#disposed && generation === this.#generation;
	}

	#complete(generation: number): void {
		if (!this.#isCurrent(generation)) return;
		this.#clearPendingTarget();
	}

	#cancelPendingNavigation(): void {
		this.#generation += 1;
		this.#internalRouteToken += 1;
		this.pendingInternalRouteKey = null;
		this.#clearPendingTarget();
	}

	#clearPendingTarget(): void {
		this.pendingChatTarget = null;
		this.pendingWindowId = null;
		this.pendingWorkflowRunTarget = null;
	}

	async #queueChatRoute(chatId: string, generation: number): Promise<void> {
		await this.#routeNavigationQueue.enqueue(async () => {
			if (!this.#isCurrent(generation) || this.#options.routeChatId === chatId) return;
			await this.#commitChatRoute(chatId);
		});
	}

	async #commitChatRoute(chatId: string): Promise<void> {
		await this.#commitRoute(conversationRouteKey('chat', chatId), () =>
			this.#options.navigateToChat(chatId),
		);
	}

	async #commitRoute(key: string, navigate: () => Promise<void>): Promise<void> {
		const echo: RouteEcho = { key, consumed: false };
		this.#routeEchoes.add(echo);
		try {
			await navigate();
		} finally {
			await tick();
			this.#routeEchoes.delete(echo);
		}
	}

	#hasRouteEcho(key: string): boolean {
		for (const echo of this.#routeEchoes) {
			if (echo.key === key) return true;
		}
		return false;
	}

	#consumeRouteEcho(key: string): boolean {
		for (const echo of this.#routeEchoes) {
			if (echo.key !== key || echo.consumed) continue;
			echo.consumed = true;
			return true;
		}
		return false;
	}

	async #queueWorkflowRunRoute(
		runId: string,
		generation: number,
		navigate: (runId: string) => Promise<void>,
	): Promise<void> {
		await this.#routeNavigationQueue.enqueue(async () => {
			if (!this.#isCurrent(generation)) return;
			await this.#commitRoute(conversationRouteKey('run', runId), () => navigate(runId));
		});
	}
}
