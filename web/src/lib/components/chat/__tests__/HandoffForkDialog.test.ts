import { cleanup, render } from '@testing-library/svelte';
import { afterEach, describe, expect, it, vi } from 'vitest';
import HandoffForkDialog from '../HandoffForkDialog.svelte';

describe('HandoffForkDialog', () => {
	afterEach(() => {
		cleanup();
		document.body.innerHTML = '';
	});

	it('shows the fork refusal reason from the server', () => {
		const reason =
			"The agent's session file for this chat was not found. Let a turn finish in this chat and fork again, or fork without the native session.";
		render(HandoffForkDialog, {
			open: true,
			reason,
			onCancel: vi.fn(),
			onConfirm: vi.fn(),
		});

		expect(document.body.textContent).toContain(reason);
		expect(document.body.textContent).toContain(
			'Garcon can carry the conversation over into a fresh session instead.',
		);
		expect(document.body.textContent).not.toContain(
			'The agent has not written this message to its own history yet',
		);
	});
});
