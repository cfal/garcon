import type { ChatBoard } from '$shared/chat-boards';
import type { ChatItemLayout } from '$lib/layout/chat-item-layout.js';
import type { LocalSettingsStore } from '$lib/stores/local-settings.svelte.js';
import type { ChatBoardPreferencesPort } from './chat-board-controller.svelte.js';

type ChatBoardSettings = Pick<
	LocalSettingsStore,
	| 'selectedChatBoardId'
	| 'chatBoardItemLayout'
	| 'chatBoardActiveColumnByBoardId'
	| 'set'
	| 'pruneChatBoardActiveColumns'
>;

export class LocalChatBoardPreferences implements ChatBoardPreferencesPort {
	constructor(private readonly settings: ChatBoardSettings) {}

	get selectedBoardId(): string | null {
		return this.settings.selectedChatBoardId;
	}

	setSelectedBoardId(boardId: string | null): void {
		this.settings.set('selectedChatBoardId', boardId);
	}

	get itemLayout(): ChatItemLayout | null {
		return this.settings.chatBoardItemLayout;
	}

	setItemLayout(layout: ChatItemLayout): void {
		this.settings.set('chatBoardItemLayout', layout);
	}

	getActiveColumnId(boardId: string): string | null {
		return this.settings.chatBoardActiveColumnByBoardId[boardId] ?? null;
	}

	setActiveColumnId(boardId: string, columnId: string): void {
		this.settings.set('chatBoardActiveColumnByBoardId', {
			...this.settings.chatBoardActiveColumnByBoardId,
			[boardId]: columnId,
		});
	}

	pruneActiveColumns(boards: readonly ChatBoard[]): void {
		this.settings.pruneChatBoardActiveColumns(boards);
	}
}
