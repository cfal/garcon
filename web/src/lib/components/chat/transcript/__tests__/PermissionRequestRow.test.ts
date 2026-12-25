import { cleanup, fireEvent, render, screen, within } from '@testing-library/svelte';
import { tick } from 'svelte';
import { afterEach, describe, expect, it, vi } from 'vitest';
import {
	AskUserQuestionToolUseMessage,
	BashToolUseMessage,
	CursorCreatePlanToolUseMessage,
	ExitPlanModeToolUseMessage,
	PermissionRequestMessage,
	parseChatMessage,
	type AskUserQuestionPrompt,
} from '$shared/chat-types';
import PermissionRequestRowTestHost from './PermissionRequestRowTestHost.svelte';
import { localExecutor, remoteExecutor } from '$lib/executors/__tests__/fixtures';
import {
	ASK_USER_QUESTION_TEXT_MAX_BYTES,
	askUserQuestionDecisionValidationError,
	normalizeAskUserQuestionDecisionResponse,
} from '$shared/ask-user-question-response';

const TS = '2026-07-02T00:00:00.000Z';

function askUserQuestionRequest(
	questionOverrides: Partial<AskUserQuestionPrompt> = {},
): PermissionRequestMessage {
	return new PermissionRequestMessage(
		TS,
		'incarnation-question',
		new AskUserQuestionToolUseMessage(TS, 'tool-question', undefined, [
			{
				id: 'Which mode?',
				prompt: 'Which mode?',
				header: 'Mode',
				options: [
					{ id: 'Fast', label: 'Fast', description: 'Quick path.' },
					{
						id: 'Careful',
						label: 'Careful',
						description: 'Detailed path.',
						preview: '<pre>careful</pre>',
					},
				],
				allowMultiple: false,
				...questionOverrides,
			},
		]),
	);
}

function titledQuestionRequest(): PermissionRequestMessage {
	return new PermissionRequestMessage(
		TS,
		'incarnation-cursor-question',
		new AskUserQuestionToolUseMessage(TS, 'tool-cursor-question', 'Choose a mode', [
			{
				id: 'mode',
				prompt: 'Which mode?',
				options: [{ id: 'agent', label: 'Agent' }],
			},
		]),
	);
}

describe('PermissionRequestRow', () => {
	afterEach(() => {
		cleanup();
	});

	it('reads and formats raw tool input only while its disclosure is open', async () => {
		const tool = new BashToolUseMessage(TS, 'tool-id', 'synthetic command');
		const readCommand = vi.fn(() => 'synthetic command');
		Object.defineProperty(tool, 'command', { get: readCommand, enumerable: true });
		const request = new PermissionRequestMessage(TS, 'permission-id', tool);
		const { rerender } = render(PermissionRequestRowTestHost, {
			request,
			onDecision: vi.fn(),
			draft: { selectedQuestionOptions: {}, rawInputOpen: false },
		});
		expect(screen.getByText('View tool input')).toBeTruthy();
		expect(readCommand).not.toHaveBeenCalled();
		await rerender({ draft: { selectedQuestionOptions: {}, rawInputOpen: true } });
		expect(readCommand).toHaveBeenCalledOnce();
		expect(screen.getByText(/synthetic command/)).toBeTruthy();
	});

	it.each(['ask-user-question-tool-use', 'cursor-ask-question-tool-use'])(
		'retains the empty-question body for %s',
		(type) => {
			const tool = parseChatMessage({
				type,
				timestamp: TS,
				toolId: 'empty-question',
				questions: [],
			});
			if (tool?.type !== 'ask-user-question-tool-use') throw new Error('Expected question');
			const request = new PermissionRequestMessage(TS, 'empty-occurrence', tool);
			render(PermissionRequestRowTestHost, { request, onDecision: vi.fn() });
			expect(screen.getAllByText('Input requested')).toHaveLength(2);
		},
	);

	it.each([undefined, 'Mode'])(
		'preserves prompt whitespace without source indentation, header=%s',
		(header) => {
			const prompt = 'Which mode?\nPick a path.';
			const request = askUserQuestionRequest({ header, prompt });
			render(PermissionRequestRowTestHost, { request, onDecision: vi.fn() });
			const shown = screen.getByText('Which mode? Pick a path.');
			expect(shown.textContent).toBe(prompt);
			expect(shown.classList.contains('whitespace-pre-wrap')).toBe(true);
		},
	);

	it('submits generic ask-user-question answers as canonical permission responses', async () => {
		const onDecision = vi.fn();
		const request = askUserQuestionRequest();

		render(PermissionRequestRowTestHost, { request, onDecision });

		const submit = screen.getByRole('button', { name: /submit answer/i }) as HTMLButtonElement;
		expect(submit.disabled).toBe(true);
		expect(submit.classList.contains('hover:bg-status-warning/90')).toBe(true);
		expect(submit.classList.contains('transition-colors')).toBe(true);
		const skip = screen.getByRole('button', { name: /skip/i });
		expect(skip.classList.contains('hover:bg-status-error/20')).toBe(true);
		expect(skip.classList.contains('transition-colors')).toBe(true);
		const iconFrame = screen.getByText('Input requested').previousElementSibling;
		expect(iconFrame?.classList.contains('border-current/25')).toBe(true);
		expect(iconFrame?.classList.contains('h-7')).toBe(true);
		expect(screen.getByText('Mode')).toBeTruthy();
		expect(screen.getByText('Mode').parentElement?.classList.contains('space-y-1')).toBe(true);
		expect(screen.getByText('Quick path.').parentElement?.classList.contains('space-y-0.5')).toBe(
			true,
		);
		expect(screen.getByText('Which mode?')).toBeTruthy();

		await fireEvent.click(screen.getByRole('radio', { name: /Careful/ }));

		expect(submit.disabled).toBe(false);
		expect(screen.getByText('<pre>careful</pre>').classList.contains('typography-chat-code')).toBe(
			true,
		);
		expect(
			screen.getByText('<pre>careful</pre>').style.getPropertyValue('--chat-code-default-size'),
		).toBe('11px');

		await fireEvent.click(submit);

		expect(onDecision).toHaveBeenCalledWith('incarnation-question', {
			allow: true,
			response: {
				type: 'ask-user-question-response',
				outcome: 'answered',
				answers: [{ questionId: 'Which mode?', selectedOptionIds: ['Careful'] }],
			},
		});
	});

	it('submits question and option IDs independently of their display labels', async () => {
		const onDecision = vi.fn();
		render(PermissionRequestRowTestHost, { request: titledQuestionRequest(), onDecision });

		await fireEvent.click(screen.getByRole('radio', { name: /Agent/ }));
		await fireEvent.click(screen.getByRole('button', { name: /submit answer/i }));

		expect(onDecision).toHaveBeenCalledWith('incarnation-cursor-question', {
			allow: true,
			response: {
				type: 'ask-user-question-response',
				outcome: 'answered',
				answers: [{ questionId: 'mode', selectedOptionIds: ['agent'] }],
			},
		});
	});

	it('submits free text through the same form gate and clears it on option selection', async () => {
		const request = askUserQuestionRequest({ allowFreeText: true });
		const onDecision = vi.fn();
		render(PermissionRequestRowTestHost, { request, onDecision });
		await fireEvent.click(screen.getByRole('radio', { name: 'Other' }));
		const input = screen.getByRole('textbox', { name: 'Which mode?' });
		await fireEvent.input(input, { target: { value: '   ' } });
		await fireEvent.submit(input.closest('form')!);
		expect(onDecision).not.toHaveBeenCalled();
		await fireEvent.input(input, { target: { value: 'Custom mode' } });
		await fireEvent.submit(input.closest('form')!);
		expect(onDecision).toHaveBeenCalledWith('incarnation-question', {
			allow: true,
			response: {
				type: 'ask-user-question-response',
				outcome: 'answered',
				answers: [{ questionId: 'Which mode?', selectedOptionIds: [], text: 'Custom mode' }],
			},
		});
		await fireEvent.click(screen.getByRole('radio', { name: /Fast/ }));
		expect(screen.queryByRole('textbox')).toBeNull();
		await fireEvent.click(screen.getByRole('button', { name: /submit answer/i }));
		expect(onDecision.mock.calls.at(-1)?.[1].response.answers).toEqual([
			{ questionId: 'Which mode?', selectedOptionIds: ['Fast'] },
		]);
	});

	it.each([
		{ notes: false, isSecret: false },
		{ notes: false, isSecret: true },
		{ notes: true, isSecret: false },
		{ notes: true, isSecret: true },
	])(
		'retains over-limit text and blocks submission, notes=$notes secret=$isSecret',
		async ({ notes, isSecret }) => {
			const onDecision = vi.fn();
			render(PermissionRequestRowTestHost, {
				request: askUserQuestionRequest({
					allowFreeText: true,
					allowNotes: notes,
					isSecret,
					options: notes ? [{ id: 'Careful', label: 'Careful' }] : [],
				}),
				onDecision,
			});
			if (notes) await fireEvent.click(screen.getByRole('radio', { name: 'Careful' }));
			const input = screen.getByLabelText<HTMLInputElement | HTMLTextAreaElement>(
				notes ? 'Notes (optional)' : 'Which mode?',
			);
			const submit = screen.getByRole<HTMLButtonElement>('button', { name: /submit answer/i });
			expect(input.hasAttribute('maxlength')).toBe(false);
			for (const character of ['x', '\u00e9']) {
				const limit =
					ASK_USER_QUESTION_TEXT_MAX_BYTES / new TextEncoder().encode(character).byteLength;
				const oversized = character.repeat(limit + 1);
				await fireEvent.input(input, { target: { value: oversized } });
				expect(input.value).toBe(oversized);
				expect(submit.disabled).toBe(true);
				await fireEvent.submit(input.closest('form')!);
				expect(onDecision).not.toHaveBeenCalled();
				await fireEvent.input(input, { target: { value: character.repeat(limit) } });
				expect(submit.disabled).toBe(false);
			}
		},
	);

	it('renders resolved secret text masked and read-only', () => {
		const request = askUserQuestionRequest({ allowFreeText: true, isSecret: true, options: [] });
		render(PermissionRequestRowTestHost, {
			request,
			onDecision: vi.fn(),
			terminal: {
				permissionOccurrenceId: request.permissionOccurrenceId,
				state: 'resolved',
				allowed: true,
				questionTextAnswers: { 'Which mode?': 'Synthetic secret' },
			},
		});
		const input = screen.getByLabelText('Which mode?') as HTMLInputElement;
		expect(input.type).toBe('password');
		expect(input.readOnly).toBe(true);
		expect(input.value).toBe('Synthetic secret');
		expect(screen.queryByRole('button', { name: /submit answer/i })).toBeNull();
	});

	it('submits options with notes through the shared gate and keeps notes when changing options', async () => {
		const onDecision = vi.fn();
		render(PermissionRequestRowTestHost, {
			request: askUserQuestionRequest({ allowFreeText: true, allowNotes: true }),
			onDecision,
		});
		expect(screen.queryByRole('textbox', { name: 'Notes (optional)' })).toBeNull();
		await fireEvent.click(screen.getByRole('radio', { name: /Careful/ }));
		const note = screen.getByRole('textbox', { name: 'Notes (optional)' });
		const submit = screen.getByRole<HTMLButtonElement>('button', { name: /submit answer/i });
		expect(submit.disabled).toBe(false);
		await fireEvent.input(note, { target: { value: '   ' } });
		expect(submit.disabled).toBe(true);
		await fireEvent.submit(note.closest('form')!);
		expect(onDecision).not.toHaveBeenCalled();
		const text = '  Only tests\nKeep defaults.  ';
		await fireEvent.input(note, { target: { value: text } });
		await fireEvent.click(screen.getByRole('radio', { name: /Fast/ }));
		expect(
			screen.getByRole<HTMLTextAreaElement>('textbox', { name: 'Notes (optional)' }).value,
		).toBe(text);
		expect(screen.getByRole<HTMLInputElement>('radio', { name: 'Other' }).checked).toBe(false);
		await fireEvent.submit(note.closest('form')!);
		expect(onDecision.mock.calls.at(-1)?.[1].response.answers).toEqual([
			{ questionId: 'Which mode?', selectedOptionIds: ['Fast'], text },
		]);
		await fireEvent.input(note, { target: { value: '' } });
		await fireEvent.click(submit);
		expect(onDecision.mock.calls.at(-1)?.[1].response.answers).toEqual([
			{ questionId: 'Which mode?', selectedOptionIds: ['Fast'] },
		]);
		await fireEvent.click(screen.getByRole('radio', { name: 'Other' }));
		expect(screen.queryByRole('textbox', { name: 'Notes (optional)' })).toBeNull();
		await fireEvent.input(screen.getByRole('textbox', { name: 'Which mode?' }), {
			target: { value: 'Custom' },
		});
		await fireEvent.click(screen.getByRole('radio', { name: /Careful/ }));
		expect(
			screen.getByRole<HTMLTextAreaElement>('textbox', { name: 'Notes (optional)' }).value,
		).toBe('');
	});

	it.each([false, true])('shows resolved options alongside notes, secret=%s', (isSecret) => {
		const request = askUserQuestionRequest({ allowFreeText: true, allowNotes: true, isSecret });
		render(PermissionRequestRowTestHost, {
			request,
			onDecision: vi.fn(),
			terminal: {
				permissionOccurrenceId: request.permissionOccurrenceId,
				state: 'resolved',
				allowed: true,
				selectedQuestionOptions: { 'Which mode?': ['Careful'] },
				questionTextAnswers: { 'Which mode?': 'Only tests\nKeep defaults.' },
			},
		});
		expect(screen.getByRole<HTMLInputElement>('radio', { name: /Careful/ }).checked).toBe(true);
		expect(screen.getByRole<HTMLInputElement>('radio', { name: 'Other' }).checked).toBe(false);
		expect(screen.getByText('Notes')).toBeTruthy();
		expect(screen.queryByText('Notes (optional)')).toBeNull();
		if (isSecret) {
			const input = screen.getByLabelText<HTMLInputElement>('Notes');
			expect(input.type).toBe('password');
			expect(input.readOnly).toBe(true);
			expect(screen.queryByText('Only tests Keep defaults.')).toBeNull();
		} else {
			expect(screen.getByText('Only tests Keep defaults.').textContent).toBe(
				'Only tests\nKeep defaults.',
			);
		}
	});

	it.each([false, true])('restores controlled answers, freeText=%s', (freeText) => {
		const draft = {
			selectedQuestionOptions: { 'Which mode?': freeText ? [] : ['Careful'] },
			questionTextAnswers: { 'Which mode?': '  Saved answer  ' },
			rawInputOpen: false,
		};
		render(PermissionRequestRowTestHost, {
			request: askUserQuestionRequest({ allowNotes: true, allowFreeText: true }),
			draft,
			onDecision: vi.fn(),
		});
		expect(screen.getByRole<HTMLInputElement>('radio', { name: /Careful/ }).checked).toBe(
			!freeText,
		);
		expect(screen.getByRole<HTMLInputElement>('radio', { name: 'Other' }).checked).toBe(freeText);
		expect(screen.getByRole<HTMLInputElement>('textbox').value).toBe('  Saved answer  ');
	});

	it.each([false, true])(
		'clears local answers when an occurrence is replaced, freeText=%s',
		async (freeText) => {
			const request = askUserQuestionRequest({
				id: '__proto__',
				allowFreeText: true,
				allowNotes: true,
			});
			const onDecision = vi.fn();
			const { container, rerender } = render(PermissionRequestRowTestHost, { request, onDecision });
			const form = container.querySelector('form')!;
			await fireEvent.click(screen.getByRole('radio', { name: freeText ? 'Other' : /Careful/ }));
			await fireEvent.input(screen.getByRole('textbox'), { target: { value: 'Saved answer' } });
			await fireEvent.submit(form);
			expect(onDecision.mock.calls[0][1].response.answers).toEqual([
				{
					questionId: '__proto__',
					selectedOptionIds: freeText ? [] : ['Careful'],
					text: 'Saved answer',
				},
			]);
			onDecision.mockClear();

			await rerender({
				request: new PermissionRequestMessage(TS, 'replacement-occurrence', request.requestedTool),
			});
			expect(container.querySelector('form')).toBe(form);
			expect(screen.getByRole<HTMLInputElement>('radio', { name: /Careful/ }).checked).toBe(false);
			expect(screen.getByRole<HTMLInputElement>('radio', { name: 'Other' }).checked).toBe(false);
			expect(screen.queryByRole('textbox')).toBeNull();
			expect(
				screen.getByRole<HTMLButtonElement>('button', { name: /submit answer/i }).disabled,
			).toBe(true);
			await fireEvent.submit(form);
			expect(onDecision).not.toHaveBeenCalled();
			await fireEvent.click(screen.getByRole('radio', { name: /Fast/ }));
			await fireEvent.submit(form);
			expect(onDecision).toHaveBeenCalledWith('replacement-occurrence', {
				allow: true,
				response: {
					type: 'ask-user-question-response',
					outcome: 'answered',
					answers: [{ questionId: '__proto__', selectedOptionIds: ['Fast'] }],
				},
			});
		},
	);

	it('accepts notes without enabling Other and clears notes when all options are unchecked', async () => {
		const onDecision = vi.fn();
		render(PermissionRequestRowTestHost, {
			request: askUserQuestionRequest({ allowNotes: true, allowMultiple: true }),
			onDecision,
		});
		expect(screen.queryByRole('checkbox', { name: 'Other' })).toBeNull();
		const fast = screen.getByRole('checkbox', { name: /Fast/ });
		const careful = screen.getByRole('checkbox', { name: /Careful/ });
		await fireEvent.click(fast);
		await fireEvent.click(careful);
		await fireEvent.input(screen.getByRole('textbox'), { target: { value: 'Shared note' } });
		await fireEvent.click(fast);
		expect(screen.getByRole<HTMLTextAreaElement>('textbox').value).toBe('Shared note');
		await fireEvent.click(screen.getByRole('button', { name: /submit answer/i }));
		expect(onDecision.mock.calls[0][1].response.answers).toEqual([
			{ questionId: 'Which mode?', selectedOptionIds: ['Careful'], text: 'Shared note' },
		]);
		await fireEvent.click(careful);
		expect(screen.queryByRole('textbox')).toBeNull();
		await fireEvent.click(fast);
		expect(screen.getByRole<HTMLTextAreaElement>('textbox').value).toBe('');
	});

	it('blocks every question submit path while reconnecting and submits the retained draft once ready', async () => {
		const onDecision = vi.fn();
		const { component } = render(PermissionRequestRowTestHost, {
			request: askUserQuestionRequest({ allowNotes: true }),
			onDecision,
			chatContext: {
				chatId: 'remote-chat',
				executorId: remoteExecutor.id,
				projectPath: '/worker/project',
			},
			executors: [localExecutor, { ...remoteExecutor, availability: 'reconnecting' }],
		});
		await fireEvent.click(screen.getByRole('radio', { name: /Careful/ }));
		const note = screen.getByRole<HTMLTextAreaElement>('textbox');
		await fireEvent.input(note, { target: { value: 'Retained note' } });
		const submit = screen.getByRole<HTMLButtonElement>('button', { name: /submit answer/i });
		const skip = screen.getByRole<HTMLButtonElement>('button', { name: /skip/i });
		expect(submit.disabled).toBe(true);
		expect(skip.disabled).toBe(true);
		await fireEvent.click(submit);
		await fireEvent.submit(note.closest('form')!);
		await fireEvent.click(skip);
		expect(onDecision).not.toHaveBeenCalled();
		expect(note.value).toBe('Retained note');
		component.executorsStore.applySnapshot([localExecutor, remoteExecutor]);
		await tick();
		expect(submit.disabled).toBe(false);
		expect(skip.disabled).toBe(false);
		await fireEvent.click(submit);
		expect(onDecision.mock.calls).toEqual([
			[
				'incarnation-question',
				{
					allow: true,
					response: {
						type: 'ask-user-question-response',
						outcome: 'answered',
						answers: [
							{ questionId: 'Which mode?', selectedOptionIds: ['Careful'], text: 'Retained note' },
						],
					},
				},
			],
		]);
	});

	it.each(['', '   '])('allows Skip with an invalid Other draft: %j', async (text) => {
		const onDecision = vi.fn();
		render(PermissionRequestRowTestHost, {
			request: askUserQuestionRequest({ allowFreeText: true }),
			onDecision,
		});
		await fireEvent.click(screen.getByRole('radio', { name: 'Other' }));
		await fireEvent.input(screen.getByRole('textbox'), { target: { value: text } });
		expect(screen.getByRole<HTMLButtonElement>('button', { name: /submit answer/i }).disabled).toBe(
			true,
		);
		const skip = screen.getByRole<HTMLButtonElement>('button', { name: /skip/i });
		expect(skip.disabled).toBe(false);
		await fireEvent.click(skip);
		expect(onDecision.mock.calls).toEqual([
			[
				'incarnation-question',
				{
					allow: false,
					response: {
						type: 'ask-user-question-response',
						outcome: 'skipped',
						reason: 'User skipped question',
					},
				},
			],
		]);
	});

	it.each([false, true])(
		'validates and submits an optionless text answer, secret=%s',
		async (isSecret) => {
			const onDecision = vi.fn();
			const { container } = render(PermissionRequestRowTestHost, {
				request: askUserQuestionRequest({ options: [], allowFreeText: true, isSecret }),
				onDecision,
			});
			const input = screen.getByLabelText<HTMLInputElement>('Which mode?');
			expect(input.type).toBe(isSecret ? 'password' : 'text');
			expect(input.readOnly).toBe(false);
			expect(container.querySelector('textarea')).toBeNull();
			expect(screen.queryByRole('radio')).toBeNull();
			const submit = screen.getByRole<HTMLButtonElement>('button', { name: /submit answer/i });
			expect(submit.disabled).toBe(true);
			await fireEvent.input(input, { target: { value: '   ' } });
			await fireEvent.submit(input.closest('form')!);
			expect(onDecision).not.toHaveBeenCalled();
			const text = '  Synthetic answer  ';
			await fireEvent.input(input, { target: { value: text } });
			expect(submit.disabled).toBe(false);
			await fireEvent.click(submit);
			expect(onDecision.mock.calls).toEqual([
				[
					'incarnation-question',
					{
						allow: true,
						response: {
							type: 'ask-user-question-response',
							outcome: 'answered',
							answers: [{ questionId: 'Which mode?', selectedOptionIds: [], text }],
						},
					},
				],
			]);
		},
	);

	it('masks pending secret notes without changing their submitted text', async () => {
		const onDecision = vi.fn();
		const { container } = render(PermissionRequestRowTestHost, {
			request: askUserQuestionRequest({ allowNotes: true, isSecret: true }),
			onDecision,
		});
		await fireEvent.click(screen.getByRole('radio', { name: /Careful/ }));
		const input = screen.getByLabelText<HTMLInputElement>('Notes (optional)');
		expect(input.type).toBe('password');
		expect(input.readOnly).toBe(false);
		expect(container.querySelector('textarea')).toBeNull();
		const text = '  Synthetic secret note  ';
		await fireEvent.input(input, { target: { value: text } });
		await fireEvent.submit(input.closest('form')!);
		expect(onDecision.mock.calls).toEqual([
			[
				'incarnation-question',
				{
					allow: true,
					response: {
						type: 'ask-user-question-response',
						outcome: 'answered',
						answers: [{ questionId: 'Which mode?', selectedOptionIds: ['Careful'], text }],
					},
				},
			],
		]);
	});

	it('requires every question and preserves independent notes and Other text in tool order', async () => {
		const onDecision = vi.fn();
		const request = new PermissionRequestMessage(
			TS,
			'multi-question',
			new AskUserQuestionToolUseMessage(TS, 'tool-multiple', undefined, [
				{
					id: 'mode',
					prompt: 'Which mode?',
					allowNotes: true,
					options: [{ id: 'careful', label: 'Careful' }],
				},
				{
					id: 'detail',
					prompt: 'Which detail?',
					allowFreeText: true,
					options: [{ id: 'default', label: 'Default' }],
				},
			]),
		);
		const { container } = render(PermissionRequestRowTestHost, { request, onDecision });
		const mode = within(screen.getByRole('group', { name: 'Which mode?' }));
		const detail = within(screen.getByRole('group', { name: 'Which detail?' }));
		const submit = screen.getByRole<HTMLButtonElement>('button', { name: /submit answer/i });
		await fireEvent.click(detail.getByRole('radio', { name: 'Other' }));
		await fireEvent.input(detail.getByRole('textbox'), { target: { value: 'Custom detail' } });
		expect(submit.disabled).toBe(true);
		await fireEvent.submit(container.querySelector('form')!);
		expect(onDecision).not.toHaveBeenCalled();
		await fireEvent.click(mode.getByRole('radio', { name: 'Careful' }));
		await fireEvent.input(mode.getByRole('textbox'), { target: { value: 'Mode note' } });
		expect(detail.getByRole<HTMLInputElement>('textbox').value).toBe('Custom detail');
		expect(submit.disabled).toBe(false);
		await fireEvent.click(submit);
		expect(onDecision.mock.calls).toEqual([
			[
				'multi-question',
				{
					allow: true,
					response: {
						type: 'ask-user-question-response',
						outcome: 'answered',
						answers: [
							{ questionId: 'mode', selectedOptionIds: ['careful'], text: 'Mode note' },
							{ questionId: 'detail', selectedOptionIds: [], text: 'Custom detail' },
						],
					},
				},
			],
		]);
	});

	it('submits q1 single, q2 multi and Other text with shared option IDs', async () => {
		const onDecision = vi.fn();
		const tool = new AskUserQuestionToolUseMessage(TS, 'tool-agy-questions', undefined, [
			{
				id: 'q1',
				prompt: 'Pick color',
				options: [
					{ id: '1', label: 'Blue' },
					{ id: '2', label: 'Green' },
				],
				allowMultiple: false,
				allowFreeText: true,
			},
			{
				id: 'q2',
				prompt: 'Pick several',
				options: [
					{ id: '1', label: 'One' },
					{ id: '2', label: 'Two' },
				],
				allowMultiple: true,
				allowFreeText: true,
			},
		]);
		const request = new PermissionRequestMessage(TS, 'occurrence-agy-questions', tool);
		const { container } = render(PermissionRequestRowTestHost, { request, onDecision });
		const form = container.querySelector('form')!;
		expect(container.querySelectorAll('form')).toHaveLength(1);
		const q1 = within(screen.getByRole('group', { name: 'Pick color' }));
		const q2 = within(screen.getByRole('group', { name: 'Pick several' }));
		const blue = q1.getByRole<HTMLInputElement>('radio', { name: 'Blue' });
		const green = q1.getByRole<HTMLInputElement>('radio', { name: 'Green' });
		const one = q2.getByRole<HTMLInputElement>('checkbox', { name: 'One' });
		const two = q2.getByRole<HTMLInputElement>('checkbox', { name: 'Two' });
		const submit = screen.getByRole<HTMLButtonElement>('button', { name: /submit answer/i });
		expect(submit.disabled).toBe(true);

		await fireEvent.click(blue);
		expect(blue.checked).toBe(true);
		expect(green.checked).toBe(false);
		expect(one.checked).toBe(false);
		expect(two.checked).toBe(false);
		expect(submit.disabled).toBe(true);

		await fireEvent.click(two);
		await fireEvent.click(one);
		expect(blue.checked).toBe(true);
		expect(green.checked).toBe(false);
		expect(one.checked).toBe(true);
		expect(two.checked).toBe(true);
		expect(submit.disabled).toBe(false);

		await fireEvent.click(submit);
		expect(onDecision.mock.calls).toEqual([
			[
				'occurrence-agy-questions',
				{
					allow: true,
					response: {
						type: 'ask-user-question-response',
						outcome: 'answered',
						answers: [
							{ questionId: 'q1', selectedOptionIds: ['1'] },
							{ questionId: 'q2', selectedOptionIds: ['2', '1'] },
						],
					},
				},
			],
		]);

		await fireEvent.click(q1.getByRole('radio', { name: 'Other' }));
		const input = q1.getByRole<HTMLInputElement>('textbox', { name: 'Pick color' });
		await fireEvent.input(input, { target: { value: '   ' } });
		expect(submit.disabled).toBe(true);
		await fireEvent.submit(form);
		expect(onDecision).toHaveBeenCalledTimes(1);

		await fireEvent.input(input, { target: { value: 'Teal' } });
		expect(one.checked).toBe(true);
		expect(two.checked).toBe(true);
		expect(submit.disabled).toBe(false);
		await fireEvent.submit(form);

		expect(onDecision).toHaveBeenNthCalledWith(2, 'occurrence-agy-questions', {
			allow: true,
			response: {
				type: 'ask-user-question-response',
				outcome: 'answered',
				answers: [
					{ questionId: 'q1', selectedOptionIds: [], text: 'Teal' },
					{ questionId: 'q2', selectedOptionIds: ['2', '1'] },
				],
			},
		});
		for (const [, decision] of onDecision.mock.calls) {
			const normalized = normalizeAskUserQuestionDecisionResponse(decision.response);
			expect(normalized).toEqual(decision.response);
			if (!normalized) throw new Error('Expected normalized question response');
			expect(askUserQuestionDecisionValidationError(tool, decision.allow, normalized)).toBeNull();
		}
	});

	it('allows Other to be unchecked on a multi-select question', async () => {
		const request = askUserQuestionRequest({ allowFreeText: true, allowMultiple: true });
		const onDecision = vi.fn();
		render(PermissionRequestRowTestHost, { request, onDecision });
		const other = screen.getByRole<HTMLInputElement>('checkbox', { name: 'Other' });
		await fireEvent.click(other);
		await fireEvent.input(screen.getByRole('textbox'), { target: { value: 'Custom' } });
		expect(other.checked).toBe(true);
		await fireEvent.click(other);
		expect(other.checked).toBe(false);
		expect(screen.queryByRole('textbox')).toBeNull();
		await fireEvent.click(screen.getByRole('checkbox', { name: /Fast/ }));
		await fireEvent.click(screen.getByRole('button', { name: /submit answer/i }));
		expect(onDecision.mock.calls[0][1].response.answers).toEqual([
			{ questionId: 'Which mode?', selectedOptionIds: ['Fast'] },
		]);
	});

	it.each([
		{ id: 'details', isSecret: false },
		{ id: 'constructor', isSecret: false },
		{ id: 'toString', isSecret: false },
		{ id: 'constructor', isSecret: true },
	])('omits unanswered terminal text controls for $id, secret=$isSecret', ({ id, isSecret }) => {
		const request = askUserQuestionRequest({ id, isSecret, allowFreeText: true, options: [] });
		const { container } = render(PermissionRequestRowTestHost, {
			request,
			onDecision: vi.fn(),
			terminal: {
				permissionOccurrenceId: request.permissionOccurrenceId,
				state: 'resolved',
				allowed: false,
			},
		});
		expect(container.querySelector('fieldset p')).toBeNull();
		expect(container.querySelector('fieldset input')).toBeNull();
		expect(container.textContent).not.toContain('[native code]');
	});

	it('preserves line breaks in resolved free text', () => {
		const request = askUserQuestionRequest({ allowFreeText: true });
		const answer = 'first line\nsecond line';
		render(PermissionRequestRowTestHost, {
			request,
			onDecision: vi.fn(),
			terminal: {
				permissionOccurrenceId: request.permissionOccurrenceId,
				state: 'resolved',
				allowed: true,
				questionTextAnswers: { 'Which mode?': answer },
			},
		});
		const shown = screen.getByText('first line second line');
		expect(shown.textContent).toBe(answer);
		expect(shown.classList.contains('whitespace-pre-wrap')).toBe(true);
		expect(screen.queryByRole('textbox')).toBeNull();
	});

	it('renders resolved generic ask-user-question answers as selected read-only options', () => {
		const onDecision = vi.fn();
		const request = askUserQuestionRequest();

		render(PermissionRequestRowTestHost, {
			request,
			onDecision,
			terminal: {
				permissionOccurrenceId: 'incarnation-question',
				state: 'resolved',
				allowed: true,
				selectedQuestionOptions: { 'Which mode?': ['Careful'] },
			},
		});

		const fast = screen.getByRole('radio', { name: /Fast/ }) as HTMLInputElement;
		const careful = screen.getByRole('radio', { name: /Careful/ }) as HTMLInputElement;

		expect(screen.getByText('Question answered')).toBeTruthy();
		expect(fast.checked).toBe(false);
		expect(careful.checked).toBe(true);
		expect(fast.disabled).toBe(true);
		expect(careful.disabled).toBe(true);
		expect(screen.queryByRole('button', { name: /submit answer/i })).toBeNull();
		expect(onDecision).not.toHaveBeenCalled();
	});

	it('renders skipped generic ask-user-question history as read-only unanswered options', () => {
		const onDecision = vi.fn();
		const request = askUserQuestionRequest();

		render(PermissionRequestRowTestHost, {
			request,
			onDecision,
			terminal: {
				permissionOccurrenceId: 'incarnation-question',
				state: 'resolved',
				allowed: false,
				reason: 'The user did not answer the questions.',
			},
		});

		const fast = screen.getByRole('radio', { name: /Fast/ }) as HTMLInputElement;
		const careful = screen.getByRole('radio', { name: /Careful/ }) as HTMLInputElement;

		expect(screen.getByText('Question skipped')).toBeTruthy();
		expect(screen.getByText('The user did not answer the questions.')).toBeTruthy();
		expect(fast.checked).toBe(false);
		expect(careful.checked).toBe(false);
		expect(fast.disabled).toBe(true);
		expect(careful.disabled).toBe(true);
		expect(screen.queryByRole('button', { name: /skip/i })).toBeNull();
		expect(onDecision).not.toHaveBeenCalled();
	});

	it('renders unrecognized ask-user-question history as neutral with its raw evidence', () => {
		const onDecision = vi.fn();
		const request = askUserQuestionRequest();
		const raw = 'A1: User Skipped';

		render(PermissionRequestRowTestHost, {
			request,
			onDecision,
			terminal: {
				permissionOccurrenceId: 'incarnation-question',
				state: 'resolved',
				reason: raw,
			},
		});

		const card = screen.getByText('Answer not recorded').closest('article');
		const fast = screen.getByRole('radio', { name: /Fast/ }) as HTMLInputElement;
		const careful = screen.getByRole('radio', { name: /Careful/ }) as HTMLInputElement;

		expect(card?.classList.contains('border-status-neutral-border')).toBe(true);
		expect(card?.classList.contains('border-status-error-border')).toBe(false);
		expect(screen.getByText(raw)).toBeTruthy();
		expect(fast.checked).toBe(false);
		expect(careful.checked).toBe(false);
		expect(fast.disabled).toBe(true);
		expect(careful.disabled).toBe(true);
		expect(screen.queryByRole('button', { name: /submit answer/i })).toBeNull();
		expect(screen.queryByRole('button', { name: /skip/i })).toBeNull();
		expect(onDecision).not.toHaveBeenCalled();
	});

	it('reports immutable controlled drafts without losing the caller-owned value', async () => {
		const onDraftChange = vi.fn();
		const draft = { selectedQuestionOptions: {}, rawInputOpen: false };
		render(PermissionRequestRowTestHost, {
			request: askUserQuestionRequest(),
			onDecision: vi.fn(),
			draft,
			onDraftChange,
		});

		await fireEvent.click(screen.getByRole('radio', { name: /Careful/ }));
		expect(onDraftChange).toHaveBeenCalledWith({
			selectedQuestionOptions: { 'Which mode?': ['Careful'] },
			questionTextAnswers: {},
			rawInputOpen: false,
		});
		expect(draft).toEqual({ selectedQuestionOptions: {}, rawInputOpen: false });
	});

	it('resolves explicit chat links without autolinking bare IDs in permission plans', () => {
		const chatId = '1788592720180699';
		const request = new PermissionRequestMessage(
			TS,
			'incarnation-plan',
			new ExitPlanModeToolUseMessage(TS, 'tool-plan', `${chatId} [Open target](/chat/${chatId})`),
		);
		const { container } = render(PermissionRequestRowTestHost, {
			request,
			onDecision: vi.fn(),
			chatTitles: { [chatId]: 'Target chat' },
			chatContext: { chatId: 'chat-1', projectPath: '/workspace/project' },
		});

		expect(screen.getByRole('link', { name: 'Open target' })).toBeTruthy();
		expect(container.querySelectorAll('[data-chat-reference-id]')).toHaveLength(1);
	});

	it('reports unavailable remote plan files without opening Local', async () => {
		const onFileOpen = vi.fn();
		const request = new PermissionRequestMessage(
			TS,
			'permission-plan',
			new ExitPlanModeToolUseMessage(TS, 'tool-plan', '[Plan file](plan.md)'),
		);
		render(PermissionRequestRowTestHost, {
			request,
			onDecision: vi.fn(),
			onFileOpen,
			chatContext: {
				chatId: 'remote-chat',
				executorId: remoteExecutor.id,
				projectPath: '/worker/project',
			},
			executors: [localExecutor, { ...remoteExecutor, availability: 'offline' }],
		});
		await fireEvent.click(screen.getByRole('link', { name: 'Plan file' }));
		expect(onFileOpen).not.toHaveBeenCalled();
		expect(screen.getByText('Files are unavailable on this executor.')).toBeTruthy();
	});

	it('resolves plan file links on the panel executor rather than the selected Local chat', async () => {
		const onFileOpen = vi.fn();
		const request = new PermissionRequestMessage(
			TS,
			'permission-plan',
			new ExitPlanModeToolUseMessage(TS, 'tool-plan', '[Plan file](plan.md)'),
		);
		render(PermissionRequestRowTestHost, {
			request,
			onDecision: vi.fn(),
			onFileOpen,
			chatContext: {
				chatId: 'remote-chat',
				executorId: remoteExecutor.id,
				projectPath: '/worker/project',
			},
			executors: [
				localExecutor,
				{
					...remoteExecutor,
					executorServices: {
						files: true,
						git: false,
						gh: false,
						terminals: false,
						directoryCreation: true,
						browser: false,
						scriptEvaluation: true,
					},
				},
			],
		});
		await fireEvent.click(screen.getByRole('link', { name: 'Plan file' }));
		expect(onFileOpen).toHaveBeenCalledWith(
			expect.objectContaining({
				executorId: remoteExecutor.id,
				fileRootPath: '/worker',
				relativePath: 'project/plan.md',
			}),
		);
	});

	it('holds answers while the chat executor reconnects', async () => {
		const onDecision = vi.fn();
		render(PermissionRequestRowTestHost, {
			request: new PermissionRequestMessage(
				TS,
				'permission-bash',
				new BashToolUseMessage(TS, 'tool-bash', 'pwd'),
			),
			onDecision,
			chatContext: {
				chatId: 'remote-chat',
				executorId: remoteExecutor.id,
				projectPath: '/worker/project',
			},
			executors: [localExecutor, { ...remoteExecutor, availability: 'reconnecting' }],
		});

		const allow = screen.getByRole('button', { name: /allow once/i }) as HTMLButtonElement;
		const deny = screen.getByRole('button', { name: /deny/i }) as HTMLButtonElement;
		expect(allow.disabled).toBe(true);
		expect(deny.disabled).toBe(true);
		expect(
			screen.getByText('Waiting for the executor to reconnect before this can be answered.'),
		).toBeTruthy();
		await fireEvent.click(allow);
		expect(onDecision).not.toHaveBeenCalled();
	});

	it("shows the agent's reason for a tool permission request", () => {
		const reason =
			'Dangerous rm operation on possibly-empty variable path: $D/* in `rm -rf $D/*` (rewrite it as "${D:?}"/* or use a literal path)';
		render(PermissionRequestRowTestHost, {
			request: new PermissionRequestMessage(
				TS,
				'permission-bash',
				new BashToolUseMessage(TS, 'tool-bash', 'rm -rf $D/*'),
				reason,
			),
			onDecision: vi.fn(),
		});

		const shown = document.querySelector('[data-permission-reason]');
		expect(shown?.textContent).toContain("Agent's reason:");
		expect(shown?.textContent).toContain(reason);
		expect(screen.getByRole('button', { name: /allow once/i })).toBeTruthy();
	});

	it.each([
		new ExitPlanModeToolUseMessage(TS, 'tool-plan', 'Proposed plan'),
		askUserQuestionRequest().requestedTool,
		titledQuestionRequest().requestedTool,
		new CursorCreatePlanToolUseMessage(TS, 'tool-cursor-plan', 'Proposed plan'),
	])(
		'shows the reason in pending and resolved $type cards as plain text',
		async (requestedTool) => {
			const reason = 'Review <b>the proposed action</b> before continuing.';
			const request = new PermissionRequestMessage(
				TS,
				'permission-specialized',
				requestedTool,
				reason,
			);
			const { container, rerender } = render(PermissionRequestRowTestHost, {
				request,
				onDecision: vi.fn(),
			});

			const pendingReason = container.querySelector('[data-permission-reason]');
			expect(pendingReason?.textContent).toContain(reason);
			expect(pendingReason?.querySelector('b')).toBeNull();

			await rerender({
				terminal: {
					permissionOccurrenceId: request.permissionOccurrenceId,
					state: 'resolved',
					allowed: true,
				},
			});
			const historicalReason = container.querySelector('[data-permission-reason]');
			expect(historicalReason?.textContent).toContain(reason);
			expect(historicalReason?.querySelector('b')).toBeNull();
		},
	);

	it('omits the reason line when the agent gives none', () => {
		render(PermissionRequestRowTestHost, {
			request: new PermissionRequestMessage(
				TS,
				'permission-bash',
				new BashToolUseMessage(TS, 'tool-bash', 'pwd'),
			),
			onDecision: vi.fn(),
		});

		expect(document.querySelector('[data-permission-reason]')).toBeNull();
	});

	it('accepts answers before the executor list has loaded', () => {
		render(PermissionRequestRowTestHost, {
			request: new PermissionRequestMessage(
				TS,
				'permission-bash',
				new BashToolUseMessage(TS, 'tool-bash', 'pwd'),
			),
			onDecision: vi.fn(),
			chatContext: {
				chatId: 'remote-chat',
				executorId: remoteExecutor.id,
				projectPath: '/worker/project',
			},
			executors: null,
		});

		expect(screen.getByRole<HTMLButtonElement>('button', { name: /allow once/i }).disabled).toBe(
			false,
		);
		expect(
			screen.queryByText('Waiting for the executor to reconnect before this can be answered.'),
		).toBeNull();
	});

	it('keeps opening the plan in a new chat available while the chat executor reconnects', () => {
		render(PermissionRequestRowTestHost, {
			request: new PermissionRequestMessage(
				TS,
				'permission-plan',
				new ExitPlanModeToolUseMessage(TS, 'tool-plan', 'Synthetic plan'),
			),
			onDecision: vi.fn(),
			chatContext: {
				chatId: 'remote-chat',
				executorId: remoteExecutor.id,
				projectPath: '/worker/project',
			},
			executors: [localExecutor, { ...remoteExecutor, availability: 'reconnecting' }],
		});

		expect(
			screen.getByRole<HTMLButtonElement>('button', { name: 'Open plan in new chat' }).disabled,
		).toBe(false);
		expect(
			screen.getByRole<HTMLButtonElement>('button', { name: 'Yes, bypass permissions' }).disabled,
		).toBe(true);
		expect(screen.getByRole<HTMLButtonElement>('button', { name: /deny/i }).disabled).toBe(true);
	});

	it('describes the new-chat prefill and Accept Edits actions in their tooltips', () => {
		render(PermissionRequestRowTestHost, {
			request: new PermissionRequestMessage(
				TS,
				'permission-plan',
				new ExitPlanModeToolUseMessage(TS, 'tool-plan', 'Synthetic plan'),
			),
			onDecision: vi.fn(),
		});

		expect(
			screen.getByRole<HTMLButtonElement>('button', { name: 'Open plan in new chat' }).title,
		).toBe('Review the plan and choose settings before starting a new chat');
		expect(
			screen.getByRole<HTMLButtonElement>('button', { name: 'Yes, approve edits' }).title,
		).toBe('Continue in this session in Accept Edits mode, auto-approving file edits');
	});
});
