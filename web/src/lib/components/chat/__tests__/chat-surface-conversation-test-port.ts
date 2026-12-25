import { vi } from 'vitest';

export const conversationTestPort = {
	attached: true,
	detach: undefined as (() => void) | undefined,
	openNavigator: vi.fn(),
	freshSessionChatIds: [] as string[],
};
