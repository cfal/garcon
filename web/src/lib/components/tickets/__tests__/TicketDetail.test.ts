import { cleanup, fireEvent, render, screen, within } from '@testing-library/svelte';
import { afterEach, expect, it, onTestFinished, vi } from 'vitest';
import type { TicketCommentView, TicketDetail } from '$shared/tickets';
import { ticketEditorFields } from '$lib/tickets/commands/ticket-form';
import { syntheticTicket, ticketTestHarness, TICKET_STORE } from './ticket-test-harness';
import Host from './TicketDetailTestHost.svelte';

afterEach(cleanup);

function setup(
	ticket: TicketDetail['ticket'] = syntheticTicket(),
	comments: TicketCommentView[] = [],
) {
	const { controller } = ticketTestHarness();
	onTestFinished(() => controller.dispose());
	controller.drafts.setPartition({ storeId: TICKET_STORE, viewerKey: 'viewer' });
	const version = { storeId: TICKET_STORE, collectionRevision: 1 };
	const detail = {
		...version,
		ticket,
		links: [],
		comments: { ...version, items: comments, nextBeforeSequence: null },
	} satisfies TicketDetail;
	const common = { controller, chats: [], username: 'Alice', ownerKey: 'alice' };
	const mutate = vi.spyOn(controller, 'mutate').mockResolvedValue(true);
	const onSubmitted = vi.fn();
	const onOpenChat = vi.fn();
	return {
		controller,
		mutate,
		onSubmitted,
		detail() {
			render(Host, {
				kind: 'detail',
				data: {
					...common,
					detail,
					error: null,
					onOpenChat,
					onOpenSource: vi.fn(),
					onBack: vi.fn(),
					onStatus: vi.fn(),
				},
			});
		},
		discussion() {
			render(Host, {
				kind: 'discussion',
				data: {
					controller,
					chats: [],
					username: 'Alice',
					detail,
					visible: true,
					onOpenChat,
					onSubmitted,
				},
			});
		},
		fields(kind: 'fields' | 'create') {
			const draft = controller.drafts.open(
				kind,
				kind === 'create' ? null : detail,
				ticketEditorFields(ticket),
			)!;
			render(Host, {
				kind: 'fields',
				data: {
					...common,
					draft,
					onSubmit: onSubmitted,
					onRefinementPendingChange: vi.fn(),
				},
			});
			return draft;
		},
	};
}

function comment(overrides: Partial<TicketCommentView> = {}): TicketCommentView {
	const ticket = syntheticTicket();
	return {
		id: 'comment-1',
		ticketId: ticket.id,
		sequence: 1,
		revision: 4,
		body: 'Original comment',
		author: ticket.createdBy,
		createdAt: ticket.createdAt,
		updatedAt: ticket.updatedAt,
		deletedAt: null,
		canEdit: true,
		...overrides,
	};
}

const button = (name: string) => screen.getByRole('button', { name });

it('guards a missing description and offers no assignment actions for a remote executor', () => {
	setup({
		...syntheticTicket(),
		description: null,
		assignee: { kind: 'executor', executorId: 'worker' },
	}).detail();
	expect(button('New chat from ticket').hasAttribute('disabled')).toBe(true);
	expect(screen.getByText('worker')).toBeTruthy();
	expect(screen.queryByRole('button', { name: /Assign to me|Release/ })).toBeNull();
});

it('hides Release from Alice when Bob owns the ticket', () => {
	setup({ ...syntheticTicket(), assignee: { kind: 'user', ownerKey: 'bob' } }).detail();
	expect(screen.getByText('bob')).toBeTruthy();
	expect(screen.queryByRole('button', { name: 'Release' })).toBeNull();
});

it('releases only the current owner using the displayed ticket revision', async () => {
	const ticket = {
		...syntheticTicket(),
		revision: 7,
		assignee: { kind: 'user' as const, ownerKey: 'alice' },
	};
	const view = setup(ticket);
	view.detail();
	await fireEvent.click(button('Release'));
	expect(view.mutate).toHaveBeenCalledWith(ticket, {
		action: 'release',
		ticketId: ticket.id,
		expectedRevision: 7,
	});
});

it('keeps dirty edits on cancellation until discard is confirmed', async () => {
	const view = setup();
	view.detail();
	await fireEvent.click(button('Edit'));
	const title = screen.getByRole('textbox', { name: 'Title' });
	await fireEvent.input(title, { target: { value: 'Revised title' } });
	await fireEvent.click(button('Cancel'));
	expect(screen.getByText('Discard this draft?')).toBeTruthy();
	await fireEvent.click(button('Keep editing'));
	expect(screen.queryByText('Discard this draft?')).toBeNull();
	expect(screen.getByRole('textbox', { name: 'Title' })).toHaveProperty('value', 'Revised title');
	await fireEvent.click(button('Cancel'));
	await fireEvent.click(button('Discard draft'));
	expect(view.controller.detail.fieldsDraft).toBeNull();
	expect(screen.getByRole('heading', { name: syntheticTicket().title })).toBeTruthy();
});

it('renders an empty discussion without paging and routes the new comments action', async () => {
	const view = setup();
	view.controller.detail.newComments = true;
	view.discussion();
	expect(screen.getByText('No comments yet. Start the discussion.')).toBeTruthy();
	expect(screen.queryByRole('button', { name: 'Earlier comments' })).toBeNull();
	await fireEvent.click(button('New comments'));
	expect(view.onSubmitted).toHaveBeenCalledOnce();
});

it('suppresses deleted bodies and actions even when the comment was editable', () => {
	setup(syntheticTicket(), [comment({ deletedAt: syntheticTicket().updatedAt })]).discussion();
	const article = within(screen.getByRole('article'));
	expect(article.getByText('Comment removed')).toBeTruthy();
	expect(article.queryByText('edited')).toBeNull();
	expect(article.queryByText('Original comment')).toBeNull();
	expect(article.queryByRole('button', { name: /Edit|Remove/ })).toBeNull();
});

it('allows cancelling removal and confirms against the comment revision', async () => {
	const ticket = syntheticTicket();
	const view = setup(ticket, [comment()]);
	view.discussion();
	await fireEvent.click(button('Remove'));
	await fireEvent.click(button('Cancel'));
	expect(view.mutate).not.toHaveBeenCalled();
	const trigger = button('Remove');
	await fireEvent.click(trigger);
	const confirmations = within(screen.getByRole('article'))
		.getAllByRole('button', { name: 'Remove' })
		.filter((candidate) => candidate !== trigger);
	expect(confirmations).toHaveLength(1);
	const [confirmation] = confirmations;
	await fireEvent.click(confirmation);
	expect(view.mutate).toHaveBeenCalledExactlyOnceWith(ticket, {
		action: 'comment-delete',
		ticketId: ticket.id,
		commentId: 'comment-1',
		expectedRevision: 4,
	});
});

it('preserves a deleted chat as the selected option until reassigned', async () => {
	const view = setup({ ...syntheticTicket(), assignee: { kind: 'chat', chatId: 'gone' } });
	const draft = view.fields('fields');
	const assignee = screen.getByRole('combobox', { name: 'Assignee' });
	expect(
		within(assignee).getByRole('option', { name: /Deleted chat.*gone/, selected: true }),
	).toBeTruthy();
	await fireEvent.change(assignee, { target: { value: 'user:alice' } });
	expect(draft.field('assignee')).toBe('user:alice');
	expect(within(assignee).queryByRole('option', { name: /Deleted chat/ })).toBeNull();
});

it.each(['create', 'fields'] as const)(
	'uses the %s title submit rule and respects composition',
	async (kind) => {
		const view = setup();
		view.fields(kind);
		const title = screen.getByRole('textbox', { name: 'Title' });
		await fireEvent.keyDown(title, { key: 'Enter', ctrlKey: true, isComposing: true });
		await fireEvent.keyDown(title, { key: 'Enter', ctrlKey: true, keyCode: 229 });
		expect(view.onSubmitted).not.toHaveBeenCalled();
		await fireEvent.keyDown(title, { key: 'Enter' });
		expect(view.onSubmitted).toHaveBeenCalledTimes(kind === 'create' ? 1 : 0);
		view.onSubmitted.mockClear();
		await fireEvent.keyDown(title, { key: 'Enter', ctrlKey: true });
		expect(view.onSubmitted).toHaveBeenCalledOnce();
	},
);
