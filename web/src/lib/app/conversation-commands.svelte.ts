import type { ChatDraftAppend } from '$lib/chat/composer/chat-draft-append.js';
import type { ConversationPanelActions } from '$lib/chat/conversation/conversation-panel-actions.js';
import type { UserMessageNavigatorCommand } from '$lib/chat/transcript/user-message-navigator-controller.svelte.js';

export interface ConversationCommands {
	readonly panelActions: ConversationPanelActions;
	readonly appendToDraft: ChatDraftAppend;
	readonly openUserMessageNavigator: UserMessageNavigatorCommand;
	reload(chatId: string): Promise<void>;
}

export class ConversationCommandsRegistry {
	#commands = $state.raw<ConversationCommands | null>(null);

	get current(): ConversationCommands | null {
		return this.#commands;
	}

	attach(commands: ConversationCommands): () => void {
		this.#commands = commands;
		return () => {
			if (this.#commands === commands) this.#commands = null;
		};
	}
}
