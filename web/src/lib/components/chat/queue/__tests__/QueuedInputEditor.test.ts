import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/svelte';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { RefinePromptResponse } from '$shared/prompt-refinement';
import * as refinementApi from '$lib/api/prompt-refinement.js';
import { resetPromptEditorStub } from '$lib/components/prompt-editor/__tests__/PromptEditorStub.svelte';
import type { ChatQueueState, QueueEntry } from '$shared/queue-state';
import * as m from '$lib/paraglide/messages.js';
import QueuedInputEditorDialogTestHost from './QueuedInputEditorDialogTestHost.svelte';

vi.mock('$lib/api/prompt-refinement.js', () => ({
	refinePrompt: vi.fn(),
}));

vi.mock('@atlaskit/pragmatic-drag-and-drop-auto-scroll/element', () => ({
	autoScrollForElements: vi.fn(() => () => {}),
}));

vi.mock('$lib/components/prompt-editor/PromptEditor.svelte', async () => ({
	default: (await import('$lib/components/prompt-editor/__tests__/PromptEditorStub.svelte'))
		.default,
}));

function entry(index: number, revision = 1, content = `Queued message ${index}`): QueueEntry {
	return {
		id: `entry-${index}`,
		content,
		kind: 'turn',
		attachments: [],
		revision,
		createdAt: '2026-07-16T00:00:00.000Z',
		updatedAt: '2026-07-16T00:00:00.000Z',
	};
}

function queue(entries: QueueEntry[], overrides: Partial<ChatQueueState> = {}): ChatQueueState {
	return {
		entries,
		steeringEntryId: null,
		recentlyDispatched: [],
		pause: null,
		reorderRevision: 0,
		...overrides,
	};
}

function dispatchedQueue(
	steerOutcome: ChatQueueState['recentlyDispatched'][number]['steerOutcome'],
) {
	return queue([], {
		recentlyDispatched: [
			{
				entryId: 'entry-0',
				revision: 1,
				dispatchedAt: '2026-07-16T00:01:00.000Z',
				steerOutcome,
			},
		],
	});
}

const noopAction = () => Promise.resolve();

function renderHost(initialQueue: ChatQueueState) {
	const actions = {
		onCreate: vi.fn(noopAction),
		onReplace: vi.fn(noopAction),
		onDelete: vi.fn(noopAction),
		onMove: vi.fn(noopAction),
		onPause: vi.fn(noopAction),
		onResume: vi.fn(noopAction),
	};
	return { ...render(QueuedInputEditorDialogTestHost, { initialQueue, ...actions }), actions };
}

async function beginEditing(index = 0): Promise<HTMLTextAreaElement> {
	const trigger = (await screen.findAllByRole('button', { name: m.chat_queue_edit_message() }))[
		index
	];
	trigger.focus();
	await fireEvent.click(trigger);
	const textarea = (await screen.findByRole('textbox', {
		name: m.chat_queue_edit_message(),
	})) as HTMLTextAreaElement;
	await waitFor(() => expect(document.activeElement).toBe(textarea));
	return textarea;
}

afterEach(() => {
	cleanup();
	document.body.innerHTML = '';
	resetPromptEditorStub();
	vi.mocked(refinementApi.refinePrompt).mockReset();
});

describe('QueuedInputEditor composer affordances', () => {
	it('discards pending refinement when execution switches to literal', async () => {
		const pending = Promise.withResolvers<RefinePromptResponse>();
		vi.mocked(refinementApi.refinePrompt).mockReturnValueOnce(pending.promise);
		const { rerender } = renderHost(queue([entry(0)]));
		const textarea = await beginEditing();
		await fireEvent.click(screen.getByRole('button', { name: m.prompt_refinement_refine() }));
		await screen.findByRole('button', { name: m.prompt_refinement_cancel() });
		const signal = vi.mocked(refinementApi.refinePrompt).mock.calls[0][1]?.signal;
		await rerender({ executionKey: 'different-target' });
		expect(signal?.aborted).toBe(true);
		pending.resolve({ success: true, refinedPrompt: 'Must not execute' });
		await pending.promise;
		expect(textarea.value).toBe('Queued message 0');
		expect(textarea.readOnly).toBe(false);
	});

	it.each(['apply', 'cancel', 'close'] as const)(
		'preserves pending refinement when the queued message departs (%s)',
		async (action) => {
			const pending = Promise.withResolvers<RefinePromptResponse>();
			vi.mocked(refinementApi.refinePrompt).mockReturnValueOnce(pending.promise);
			const { component, actions } = renderHost(queue([entry(0), entry(1)]));
			const original = await beginEditing(0);
			await fireEvent.click(screen.getByRole('button', { name: m.prompt_refinement_refine() }));
			await screen.findByRole('button', { name: m.prompt_refinement_cancel() });
			const signal = vi.mocked(refinementApi.refinePrompt).mock.calls[0][1]?.signal;
			component.setQueue(queue([entry(1)]));
			await screen.findByText(m.chat_queue_no_longer_queued());
			const recovery = screen.getByRole<HTMLTextAreaElement>('textbox', {
				name: m.chat_queue_edit_message(),
			});
			expect(recovery).toBe(original);
			expect(signal?.aborted).toBe(false);
			if (action === 'cancel') {
				await fireEvent.click(screen.getByRole('button', { name: m.prompt_refinement_cancel() }));
			} else if (action === 'close') {
				await fireEvent.click(screen.getByRole('button', { name: m.common_cancel() }));
			}
			pending.resolve({ success: true, refinedPrompt: 'Refined recovered draft' });
			await pending.promise;
			if (action === 'apply') {
				await waitFor(() => expect(recovery.value).toBe('Refined recovered draft'));
				await waitFor(() => expect(document.activeElement).toBe(recovery));
			} else {
				expect(signal?.aborted).toBe(true);
				expect(recovery.value).toBe('Queued message 0');
				if (action === 'close') expect(screen.queryByRole('textbox')).toBeNull();
			}
			for (const callback of Object.values(actions)) expect(callback).not.toHaveBeenCalled();
		},
	);

	it('opens only the selected message without queue management controls', async () => {
		renderHost(queue([entry(0), entry(1)]));
		const textarea = await beginEditing(0);
		const dialog = screen.getByRole('dialog');
		expect(textarea.value).toBe('Queued message 0');
		expect(dialog.contains(textarea)).toBe(true);
		expect(within(dialog).queryByText('Queued message 1')).toBeNull();
		expect(within(dialog).queryByRole('list')).toBeNull();
		expect(within(dialog).queryByRole('button', { name: /Move|Pause|Remove/ })).toBeNull();
	});

	it('refines the queued draft through the prompt target', async () => {
		vi.mocked(refinementApi.refinePrompt).mockResolvedValueOnce({
			success: true,
			refinedPrompt: 'Refined queued message',
		});
		renderHost(queue([entry(0)]));
		const textarea = await beginEditing(0);

		await fireEvent.click(screen.getByRole('button', { name: m.prompt_refinement_refine() }));

		await waitFor(() => expect(textarea.value).toBe('Refined queued message'));
		expect(vi.mocked(refinementApi.refinePrompt).mock.calls[0]?.[0]).toEqual({
			draft: 'Queued message 0',
			target: 'prompt',
		});
		expect(screen.getByTestId('queue-notifications').textContent).toContain(
			m.prompt_refinement_refined(),
		);
		expect(document.activeElement).toBe(textarea);
		expect(textarea.selectionStart).toBe('Refined queued message'.length);
	});

	it('locks draft mutations while refinement is pending and cancels on Escape first', async () => {
		const pending = Promise.withResolvers<RefinePromptResponse>();
		vi.mocked(refinementApi.refinePrompt).mockReturnValueOnce(pending.promise);
		renderHost(queue([entry(0)]));
		const textarea = await beginEditing(0);
		const dialog = screen.getByRole('dialog');

		await fireEvent.click(screen.getByRole('button', { name: m.prompt_refinement_refine() }));
		await screen.findByRole('button', { name: m.prompt_refinement_cancel() });
		const [, options] = vi.mocked(refinementApi.refinePrompt).mock.calls[0];

		expect(textarea.readOnly).toBe(true);
		expect(
			(screen.getByRole('button', { name: m.chat_queue_save_edit() }) as HTMLButtonElement)
				.disabled,
		).toBe(true);
		expect(
			(
				screen.getByRole('button', {
					name: m.chat_queue_open_expanded_editor(),
				}) as HTMLButtonElement
			).disabled,
		).toBe(true);
		await fireEvent.keyDown(textarea, { key: 'Enter', ctrlKey: true });
		expect(vi.mocked(refinementApi.refinePrompt)).toHaveBeenCalledOnce();

		await fireEvent.keyDown(dialog, { key: 'Escape' });
		expect((options?.signal as AbortSignal).aborted).toBe(true);
		expect(screen.getByRole('dialog')).toBeTruthy();
		expect(document.activeElement).toBe(textarea);
		expect(textarea.readOnly).toBe(false);

		await fireEvent.keyDown(dialog, { key: 'Escape' });
		await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
	});

	it('discards an editor with pending refinement by aborting the request', async () => {
		const pending = Promise.withResolvers<RefinePromptResponse>();
		vi.mocked(refinementApi.refinePrompt).mockReturnValueOnce(pending.promise);
		renderHost(queue([entry(0)]));
		await beginEditing(0);

		await fireEvent.click(screen.getByRole('button', { name: m.prompt_refinement_refine() }));
		await screen.findByRole('button', { name: m.prompt_refinement_cancel() });
		const [, options] = vi.mocked(refinementApi.refinePrompt).mock.calls[0];

		await fireEvent.click(screen.getByRole('button', { name: m.common_cancel() }));

		expect((options?.signal as AbortSignal).aborted).toBe(true);
		await waitFor(() => expect(screen.queryByRole('textbox')).toBeNull());
	});

	it('ignores a refinement result after a newer editor session begins', async () => {
		const pending = Promise.withResolvers<RefinePromptResponse>();
		vi.mocked(refinementApi.refinePrompt).mockReturnValueOnce(pending.promise);
		const { component } = renderHost(queue([entry(0), entry(1)]));
		await beginEditing(0);

		await fireEvent.click(screen.getByRole('button', { name: m.prompt_refinement_refine() }));
		component.beginEdit(entry(1));
		const nextTextarea = (await waitFor(() => {
			const textbox = screen.getByRole('textbox', {
				name: m.chat_queue_edit_message(),
			}) as HTMLTextAreaElement;
			expect(textbox.value).toBe('Queued message 1');
			return textbox;
		})) as HTMLTextAreaElement;

		pending.resolve({ success: true, refinedPrompt: 'Stale refined draft' });

		await waitFor(() =>
			expect(screen.getByTestId('queue-notifications').textContent).toContain(
				m.prompt_refinement_draft_changed(),
			),
		);
		expect(nextTextarea.value).toBe('Queued message 1');
	});

	it.each([
		['not-sent', () => m.chat_notice_pending_steer_not_sent()],
		['unknown', () => m.chat_notice_pending_steer_unknown()],
	] as const)(
		'reports a steer that was %s instead of already sent to an editor that did not send it',
		async (steerOutcome, notice) => {
			const { component } = renderHost(queue([entry(0)]));
			await beginEditing(0);

			component.setQueue(dispatchedQueue(steerOutcome));

			await waitFor(() => expect(screen.getByText(notice())).toBeTruthy());
			expect(screen.queryByText(m.chat_queue_already_sent())).toBeNull();
			expect(
				(
					screen.getByRole('button', {
						name: m.chat_queue_queue_draft_as_new(),
					}) as HTMLButtonElement
				).disabled,
			).toBe(false);
		},
	);

	it.each([['submitted'], [undefined]] as const)(
		'still reports already sent for a delivered steer (%s)',
		async (steerOutcome) => {
			const { component } = renderHost(queue([entry(0)]));
			await beginEditing(0);

			component.setQueue(dispatchedQueue(steerOutcome));

			await waitFor(() => expect(screen.getByText(m.chat_queue_already_sent())).toBeTruthy());
			expect(screen.queryByText(m.chat_notice_pending_steer_not_sent())).toBeNull();
		},
	);

	it('blocks refinement while the edited entry is steering', async () => {
		const { component } = renderHost(queue([entry(0), entry(1)]));
		await beginEditing(1);

		component.setQueue(queue([entry(0), entry(1)], { steeringEntryId: 'entry-1' }));

		await waitFor(() => expect(screen.getByText(m.chat_queue_steering())).toBeTruthy());
		expect(
			(screen.getByRole('button', { name: m.prompt_refinement_refine() }) as HTMLButtonElement)
				.disabled,
		).toBe(true);
	});

	it('expands the draft into the shared editor and restores the compact field on close', async () => {
		renderHost(queue([entry(0)]));
		const textarea = await beginEditing(0);
		await fireEvent.input(textarea, { target: { value: 'Draft to expand' } });
		textarea.setSelectionRange(5, 9, 'backward');

		await fireEvent.click(
			screen.getByRole('button', { name: m.chat_queue_open_expanded_editor() }),
		);
		const editorDialog = await screen.findByRole('dialog', {
			name: m.chat_queue_expanded_editor_title(),
		});
		const expandedEditor = await within(editorDialog).findByRole('textbox', {
			name: m.chat_queue_expanded_editor_label(),
		});
		expect((expandedEditor as HTMLTextAreaElement).value).toBe('Draft to expand');

		const { emitLastPromptEditorTextChange } =
			await import('$lib/components/prompt-editor/__tests__/PromptEditorStub.svelte');
		emitLastPromptEditorTextChange('Draft expanded and edited');
		await waitFor(() => expect(textarea.value).toBe('Draft expanded and edited'));

		await fireEvent.click(
			within(editorDialog).getByRole('button', { name: m.prompt_editor_close() }),
		);
		await waitFor(() =>
			expect(
				screen.queryByRole('dialog', { name: m.chat_queue_expanded_editor_title() }),
			).toBeNull(),
		);
		expect(document.activeElement).toBe(textarea);
		expect(textarea.selectionStart).toBe(5);
		expect(textarea.selectionEnd).toBe(9);
		expect(textarea.selectionDirection).toBe('backward');
	});

	it('keeps an expanded departed draft editable and preserves its field', async () => {
		const { component } = renderHost(queue([entry(0), entry(1)]));
		const textarea = await beginEditing(0);

		await fireEvent.click(
			screen.getByRole('button', { name: m.chat_queue_open_expanded_editor() }),
		);
		const editorDialog = await screen.findByRole('dialog', {
			name: m.chat_queue_expanded_editor_title(),
		});
		await within(editorDialog).findByRole('textbox', {
			name: m.chat_queue_expanded_editor_label(),
		});

		component.setQueue(queue([entry(1)]));

		await waitFor(() => expect(screen.getByText(m.chat_queue_no_longer_queued())).toBeTruthy());
		const { emitLastPromptEditorTextChange } =
			await import('$lib/components/prompt-editor/__tests__/PromptEditorStub.svelte');
		emitLastPromptEditorTextChange('Recovered from the expanded editor');

		const recoveryTextarea = (await waitFor(() =>
			screen.getByRole('textbox', { name: m.chat_queue_edit_message() }),
		)) as HTMLTextAreaElement;
		expect(recoveryTextarea).toBe(textarea);
		expect(recoveryTextarea.value).toBe('Recovered from the expanded editor');
		expect(
			screen.getByRole('dialog', { name: m.chat_queue_edit_message() }).contains(recoveryTextarea),
		).toBe(true);
		expect(
			(screen.getByRole('button', { name: m.chat_queue_queue_draft_as_new() }) as HTMLButtonElement)
				.disabled,
		).toBe(false);

		await fireEvent.click(
			within(editorDialog).getByRole('button', { name: m.prompt_editor_close() }),
		);
		await waitFor(() => expect(document.activeElement).toBe(recoveryTextarea));
	});

	it('refines from the expanded editor and keeps focus there', async () => {
		vi.mocked(refinementApi.refinePrompt).mockResolvedValueOnce({
			success: true,
			refinedPrompt: 'Refined from expanded',
		});
		renderHost(queue([entry(0)]));
		await beginEditing(0);

		await fireEvent.click(
			screen.getByRole('button', { name: m.chat_queue_open_expanded_editor() }),
		);
		const editorDialog = await screen.findByRole('dialog', {
			name: m.chat_queue_expanded_editor_title(),
		});
		const expandedEditor = (await within(editorDialog).findByRole('textbox', {
			name: m.chat_queue_expanded_editor_label(),
		})) as HTMLTextAreaElement;

		await fireEvent.click(
			within(editorDialog).getByRole('button', { name: m.prompt_refinement_refine() }),
		);

		await waitFor(() => expect(expandedEditor.value).toBe('Refined from expanded'));
		await waitFor(() => expect(document.activeElement).toBe(expandedEditor));
		const compactTextarea = screen.getByRole('textbox', {
			name: m.chat_queue_edit_message(),
		}) as HTMLTextAreaElement;
		expect(compactTextarea.value).toBe('Refined from expanded');
	});
});
