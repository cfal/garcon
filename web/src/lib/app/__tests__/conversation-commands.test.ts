import { cleanup, render, screen } from '@testing-library/svelte';
import { flushSync } from 'svelte';
import { afterEach, describe, expect, it } from 'vitest';
import {
	ConversationCommandsRegistry,
	type ConversationCommands,
} from '../conversation-commands.svelte.js';
import { recordingPanelActions } from '$lib/chat/conversation/__tests__/recording-panel-actions.js';
import ConversationCommandsTestHost from './ConversationCommandsTestHost.svelte';

function commands(): ConversationCommands {
	return {
		panelActions: recordingPanelActions(() => {}),
		appendToDraft: () => 'appended',
		openUserMessageNavigator: () => {},
		reload: async () => {},
	};
}

afterEach(cleanup);

describe('ConversationCommandsRegistry', () => {
	it('holds nothing until a conversation attaches', () => {
		expect(new ConversationCommandsRegistry().current).toBeNull();
	});

	it('publishes the attached conversation and clears it when that conversation detaches', () => {
		const registry = new ConversationCommandsRegistry();
		const attached = commands();
		const detach = registry.attach(attached);
		expect(registry.current).toBe(attached);

		detach();

		expect(registry.current).toBeNull();
	});

	it('keeps the replacement when the replaced conversation detaches after it', () => {
		const registry = new ConversationCommandsRegistry();
		const detachReplaced = registry.attach(commands());
		const replacement = commands();
		const detachReplacement = registry.attach(replacement);

		detachReplaced();

		expect(registry.current).toBe(replacement);
		detachReplacement();
		expect(registry.current).toBeNull();
	});

	it('keeps the replacement when the replaced conversation detaches a second time', () => {
		const registry = new ConversationCommandsRegistry();
		const detachReplaced = registry.attach(commands());
		detachReplaced();
		const replacement = commands();
		registry.attach(replacement);

		detachReplaced();

		expect(registry.current).toBe(replacement);
	});

	it('shows readers nothing, then the attached conversation, then nothing once it detaches', () => {
		const registry = new ConversationCommandsRegistry();
		render(ConversationCommandsTestHost, { registry });
		const shown = () => screen.getByTestId('attachment').textContent;

		expect(shown()).toBe('none');
		const detachReplaced = registry.attach(commands());
		flushSync();
		expect(shown()).toBe('attached');

		const replacement = commands();
		const detachReplacement = registry.attach(replacement);
		flushSync();
		expect(registry.current).toBe(replacement);

		detachReplaced();
		flushSync();
		expect(shown()).toBe('attached');
		expect(registry.current).toBe(replacement);

		detachReplacement();
		flushSync();
		expect(shown()).toBe('none');
	});
});
