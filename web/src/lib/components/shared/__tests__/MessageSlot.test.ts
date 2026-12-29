import { cleanup, render } from '@testing-library/svelte';
import { afterEach, expect, it } from 'vitest';
import MessageSlotTestHost from './MessageSlotTestHost.svelte';

afterEach(cleanup);

it('renders its content between the two parts of a message', () => {
	const { container } = render(MessageSlotTestHost, {
		message: (slot: string) => `Switch to ${slot}?`,
	});
	expect(container.textContent).toBe('Switch to value?');
	expect(container.querySelector('strong')?.textContent).toBe('value');
});
