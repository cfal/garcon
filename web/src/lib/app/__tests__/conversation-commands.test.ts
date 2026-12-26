import { describe, expect, it } from 'vitest';
import { ConversationCommandsRegistry } from '../conversation-commands.svelte.js';
import { testConversationCommands } from './conversation-commands-fixture.js';

describe('ConversationCommandsRegistry', () => {

	it('publishes the attached conversation and clears it when that conversation detaches', () => {
		const registry = new ConversationCommandsRegistry();
		const attached = testConversationCommands();
		const detach = registry.attach(attached);
		expect(registry.current).toBe(attached);

		detach();

		expect(registry.current).toBeNull();
	});

	it('keeps the replacement when the replaced conversation detaches after it', () => {
		const registry = new ConversationCommandsRegistry();
		const detachReplaced = registry.attach(testConversationCommands());
		const replacement = testConversationCommands();
		const detachReplacement = registry.attach(replacement);

		detachReplaced();

		expect(registry.current).toBe(replacement);
		detachReplacement();
		expect(registry.current).toBeNull();
	});

	it('keeps the replacement when the replaced conversation detaches a second time', () => {
		const registry = new ConversationCommandsRegistry();
		const detachReplaced = registry.attach(testConversationCommands());
		detachReplaced();
		const replacement = testConversationCommands();
		registry.attach(replacement);

		detachReplaced();

		expect(registry.current).toBe(replacement);
	});
});
