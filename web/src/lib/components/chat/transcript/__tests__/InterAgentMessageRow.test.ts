import { render, screen } from '@testing-library/svelte';
import { describe, expect, it } from 'vitest';
import { UserMessage } from '$shared/chat-types';
import { parseChatId } from '$shared/chat-id';
import InterAgentMessageRow from '../rows/InterAgentMessageRow.svelte';

const AT = '2026-08-28T00:00:00.000Z';
const SENDER = parseChatId('1787974832309199');

describe('InterAgentMessageRow user messages', () => {
	it('links a named sender and renders the body as Markdown', () => {
		const message = new UserMessage(AT, 'Body **bold**', undefined, {
			interAgentMessage: { fromChatId: SENDER, format: 'envelope' },
		});
		render(InterAgentMessageRow, {
			message,
			detail: message.metadata!.interAgentMessage!,
			resolveChatReference: () => ({ title: 'Sender chat', isCurrent: false }),
		});

		expect(screen.getByText('bold', { selector: 'strong' })).toBeTruthy();
		expect(screen.getByRole('link').getAttribute('href')).toBe(`/chat/${SENDER}`);
		expect(screen.getByText('Sender chat')).toBeTruthy();
	});

	it('shows a hidden sender as another chat without a link or ID', () => {
		const message = new UserMessage(AT, 'Private sender', undefined, {
			interAgentMessage: { fromChatId: null, format: 'envelope' },
		});
		const { container } = render(InterAgentMessageRow, {
			message,
			detail: message.metadata!.interAgentMessage!,
		});

		expect(screen.getByText('another chat')).toBeTruthy();
		expect(container.querySelector('[data-chat-reference-id]')).toBeNull();
		expect(container.querySelector('a')).toBeNull();
	});

	it('links a workflow report to the sending run', () => {
		const message = new UserMessage(AT, 'Review completed', undefined, {
			interAgentMessage: { fromChatId: null, fromRunId: SENDER, format: 'plain' },
		});
		const { container } = render(InterAgentMessageRow, {
			message,
			detail: message.metadata!.interAgentMessage!,
		});
		expect(container.querySelector('a')?.getAttribute('href')).toContain(`?workflowRun=${SENDER}`);
		expect(screen.getByText('Review completed')).toBeTruthy();
	});

	it('keeps a styled prompt title and disclosure with its sender card', () => {
		const message = new UserMessage(
			AT,
			'First task',
			undefined,
			{ interAgentMessage: { fromChatId: SENDER, format: 'plain' } },
			{ origin: 'cli', style: 'info', title: 'Delegated task', disclosure: 'collapsed' },
		);
		const { container } = render(InterAgentMessageRow, {
			message,
			detail: message.metadata!.interAgentMessage!,
			presentation: message.presentation,
		});

		expect(screen.getByText('Delegated task')).toBeTruthy();
		expect(screen.getByText('Received Message')).toBeTruthy();
		expect(container.querySelector('[data-slot="collapsible-body"]')?.className).toContain(
			'collapsible-body-collapsed',
		);
	});
});
