import type { ConversationCommands } from '../conversation-commands.svelte.js';
import { recordingPanelActions } from '$lib/chat/conversation/__tests__/recording-panel-actions.js';

export function testConversationCommands(
	overrides: Partial<ConversationCommands> = {},
): ConversationCommands {
	return {
		panelActions: recordingPanelActions(() => {}),
		appendToDraft: () => 'appended',
		openUserMessageNavigator: () => {},
		reload: async () => {},
		...overrides,
	};
}
