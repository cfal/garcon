import type { ProjectTarget } from '$shared/project-resolution';
import type { ChatSessionsStore } from '$lib/chat/sessions/chat-sessions.svelte.js';
import type { ProjectResolutionStore } from '$lib/project-paths/project-resolution-store.svelte.js';

export class ProjectBindingRefresh {
	readonly #refreshes = new Map<string, Promise<void>>();
	#stopBindingChanges: (() => void) | null = null;
	#disposed = false;

	constructor(
		private readonly chats: Pick<
			ChatSessionsStore,
			'byId' | 'orderedChats' | 'onProjectPathChanged' | 'quietRefreshChats'
		>,
	) {}

	readonly bindingChanged = (target: Extract<ProjectTarget, { kind: 'chat' }>): void => {
		if (this.#disposed) return;
		if (this.chats.byId[target.chatId]?.projectPath !== target.projectPath) return;
		if (this.#refreshes.has(target.chatId)) return;
		const refresh = (async () => {
			try {
				await this.chats.quietRefreshChats();
			} catch {}
		})();
		this.#refreshes.set(target.chatId, refresh);
		void refresh.then(() => {
			if (this.#refreshes.get(target.chatId) === refresh) {
				this.#refreshes.delete(target.chatId);
			}
		});
	};

	start(
		projectResolution: Pick<
			ProjectResolutionStore,
			'markObsoleteChatTargets' | 'removeChatTargets'
		>,
	): void {
		this.#stopBindingChanges = this.chats.onProjectPathChanged(
			(chatId, projectPath, executorId) => {
				if (projectPath === null) projectResolution.removeChatTargets(chatId);
				else projectResolution.markObsoleteChatTargets(chatId, projectPath, executorId);
			},
		);
		for (const chat of this.chats.orderedChats) {
			if (chat.status !== 'draft') {
				projectResolution.markObsoleteChatTargets(chat.id, chat.projectPath, chat.executorId);
			}
		}
	}

	destroy(): void {
		this.#disposed = true;
		this.#stopBindingChanges?.();
		this.#stopBindingChanges = null;
	}
}
