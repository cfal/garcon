import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { JsonValue } from '$shared/json';
import { WORKFLOW_DATA_MAX_DEPTH } from '$lib/workflows/fields/workflow-field-values.js';
import WorkflowFixtureForm from '../WorkflowFixtureForm.svelte';

afterEach(cleanup);

const copy = vi.hoisted(() => vi.fn<(value: string) => Promise<boolean>>());
vi.mock('$lib/utils/clipboard.js', () => ({ copyToClipboard: copy }));

function nested(levels: number): JsonValue {
	let value: JsonValue = 1;
	for (let level = 0; level < levels; level += 1) value = [value];
	return value;
}

describe('WorkflowFixtureForm', () => {
	it('submits a fields question without asking for a choice', async () => {
		const onsubmit = vi.fn();
		render(WorkflowFixtureForm, { formId: 'question', liveDecision: true, accepts: ['decision'], choices: [{ id: '', fields: { notes: 'text', ready: 'boolean' } }], submitLabel: 'Submit', onsubmit });
		expect(screen.queryByRole('radio')).toBeNull();
		await fireEvent.input(screen.getByRole('textbox'), { target: { value: 'first\nsecond' } });
		await fireEvent.click(screen.getByRole('button', { name: 'Submit' }));
		expect(onsubmit).toHaveBeenCalledWith({ decision: { choice: '', fields: { notes: 'first\nsecond', ready: false } } });
	});

	it('binds simulated turn snapshots to the original receipt', async () => {
		const onsubmit = vi.fn();
		const receipt = { kind: 'chat', chatId: 'sim:sim/1:1', turnId: 'sim-turn:sim/1:1', delivery: 'steered', receiptId: 'one' };
		render(WorkflowFixtureForm, { formId: 'check', accepts: ['turn'], workspaceIntent: { receipt, wait: false }, choices: [], submitLabel: 'Continue', onsubmit });
		const input = screen.getByRole('textbox');
		const submit = screen.getByRole('button', { name: 'Continue' });
		const result = { kind: receipt.kind, chatId: receipt.chatId, turnId: receipt.turnId, delivery: receipt.delivery, status: 'running', text: null, error: null, checkpoint: null };
		for (const patch of [{ turnId: 'other' }, { text: 'early' }]) {
			await fireEvent.input(input, { target: { value: JSON.stringify({ ...result, ...patch }) } });
			await fireEvent.click(submit);
			expect(onsubmit).not.toHaveBeenCalled();
		}
		await fireEvent.input(input, { target: { value: JSON.stringify(result) } });
		await fireEvent.click(submit);
		expect(onsubmit).toHaveBeenCalledWith({ turn: { result } });
	});

	it('submits an admission-only fixture without a synthetic completion', async () => {
		const onsubmit = vi.fn();
		render(WorkflowFixtureForm, { formId: 'admission', accepts: ['agent-started'], choices: [], submitLabel: 'Continue', onsubmit });
		expect(screen.queryByRole('textbox')).toBeNull();
		await fireEvent.click(screen.getByRole('button', { name: 'Continue' }));
		expect(onsubmit).toHaveBeenCalledWith({ agentStarted: {} });
	});

	it('accepts a synthetic ticket receipt for simulation without calling the ticket API', async () => {
		const onsubmit = vi.fn();
		render(WorkflowFixtureForm, { formId: 'ticket', accepts: ['workspace'], choices: [], submitLabel: 'Continue', onsubmit });
		const receipt = { storeId: '11111111-1111-4111-8111-111111111111', ticketId: 'G-1', revision: 1, status: 'open', collectionRevision: 1 };
		const result = { kind: 'ticketWrite', receipt };
		const input = screen.getByRole('textbox', { name: 'Workspace result (JSON)' });
		const submit = screen.getByRole('button', { name: 'Continue' });
		await fireEvent.input(input, { target: { value: JSON.stringify({ ...result, receipt: { ...receipt, storeId: 'invalid' } }) } });
		await fireEvent.click(submit);
		expect(onsubmit).not.toHaveBeenCalled();
		expect(screen.getByRole('alert')).toBeTruthy();
		await fireEvent.input(input, { target: { value: JSON.stringify(result) } });
		await fireEvent.click(submit);
		expect(onsubmit).toHaveBeenCalledWith({ workspace: { result } });
	});

	it('uses synthetic scheduling evidence without turning uncertainty into a saved schedule', async () => {
		const onsubmit = vi.fn();
		const chatId = 'sim:sim/2:review:sample%2Fitem/1:1';
		render(WorkflowFixtureForm, {
			formId: 'schedule', accepts: ['workspace'], choices: [], submitLabel: 'Continue', onsubmit,
			workspaceIntent: { kind: 'schedulePrompt', chatId },
		});
		const input = screen.getByRole('textbox', { name: 'Workspace result (JSON)' });
		const submit = screen.getByRole('button', { name: 'Continue' });
		const result = { kind: 'schedulePrompt', chatId, outcome: {
			status: 'uncertain', scheduleId: '00000000-0000-4000-8000-000000000001',
		} };
		await fireEvent.input(input, { target: { value: JSON.stringify(result) } });
		await fireEvent.click(submit);
		expect(onsubmit).toHaveBeenCalledOnce();
		expect(onsubmit).toHaveBeenCalledWith({ workspace: { result } });
	});

	it('copies exact simulator-issued Stop addresses and submits only an inert fixture', async () => {
		const onsubmit = vi.fn();
		const chatId = 'sim:sim/2:review:sample%2Fitem/1:1';
		const turnId = 'sim-turn:sim/2:review:sample%2Fitem/1:1';
		copy.mockReset().mockResolvedValue(true);
		render(WorkflowFixtureForm, {
			formId: 'stop', accepts: ['workspace'], choices: [], submitLabel: 'Continue', onsubmit,
			workspaceIntent: { kind: 'stopAgent', chatId, turnId },
		});
		expect(screen.getByText(chatId)).toBeTruthy();
		expect(screen.getByText(turnId)).toBeTruthy();
		expect(screen.queryByRole('link')).toBeNull();
		await fireEvent.click(screen.getByRole('button', { name: 'Copy simulated chat ID' }));
		await fireEvent.click(screen.getByRole('button', { name: 'Copy simulated turn ID' }));
		expect(copy.mock.calls).toEqual([[chatId], [turnId]]);
		expect(onsubmit).not.toHaveBeenCalled();
		const result = { kind: 'stopAgent', chatId, turnId, outcome: 'interrupt-requested' };
		await fireEvent.input(screen.getByRole('textbox', { name: 'Workspace result (JSON)' }), { target: { value: JSON.stringify(result) } });
		await fireEvent.click(screen.getByRole('button', { name: 'Continue' }));
		expect(onsubmit).toHaveBeenCalledExactlyOnceWith({ workspace: { result } });
	});
	it('uses the simulated deadline without consulting the clock', async () => {
		const onsubmit = vi.fn();
		render(WorkflowFixtureForm, {
			formId: 'timer-form', accepts: ['timer-fired'], choices: [],
			timerDeadline: 1_800_000_000_000, submitLabel: 'Continue', onsubmit,
		});
		const deadline = screen.getByRole<HTMLInputElement>('textbox', { name: 'Timer deadline (UTC milliseconds)' });
		expect(deadline.readOnly).toBe(true);
		expect(deadline.value).toBe('1800000000000');
		await fireEvent.click(screen.getByRole('button', { name: 'Continue' }));
		expect(onsubmit).toHaveBeenCalledWith({ timerFired: { dueAtMs: 1_800_000_000_000 } });
	});

	it('requires a typed synthetic workspace response', async () => {
		const onsubmit = vi.fn();
		render(WorkflowFixtureForm, {
			formId: 'workspace-form', accepts: ['workspace'], choices: [], submitLabel: 'Continue', onsubmit,
		});
		const input = screen.getByRole('textbox', { name: 'Workspace result (JSON)' });
		const submit = screen.getByRole('button', { name: 'Continue' });
		await fireEvent.input(input, { target: { value: '{"kind":"listChats","items":[]}' } });
		await fireEvent.click(submit);
		expect(screen.getByRole('alert')).toBeTruthy();
		expect(onsubmit).not.toHaveBeenCalled();
		const result = { kind: 'listChats', items: [], page: { offset: 0, limit: 1, total: 0, hasMore: false } };
		await fireEvent.input(input, { target: { value: JSON.stringify(result) } });
		await fireEvent.click(submit);
		expect(onsubmit).toHaveBeenCalledWith({ workspace: { result } });
		const checkpoint = { kind: 'captureCheckpoint', chatId: 'sim:sim/1:1', checkpointId: 'sim:checkpoint' };
		await fireEvent.input(input, { target: { value: JSON.stringify(checkpoint) } });
		await fireEvent.click(submit);
		expect(onsubmit).toHaveBeenLastCalledWith({ workspace: { result: checkpoint } });
	});

	it('names a decision field with malformed JSON and submits once it is valid', async () => {
		const onsubmit = vi.fn();
		render(WorkflowFixtureForm, {
			formId: 'decision-form',
			accepts: ['decision'],
			choices: [{ id: 'revise', fields: { notes: 'json', count: 'number' } }],
			submitLabel: 'Add',
			onsubmit,
		});
		await fireEvent.input(screen.getByRole('textbox', { name: 'notes (json)' }), {
			target: { value: '{"lines":' },
		});
		await fireEvent.input(screen.getByLabelText('count (number)'), { target: { value: '2' } });
		await fireEvent.click(screen.getByRole('button', { name: 'Add' }));
		expect(screen.getByRole('alert').textContent).toBe('The value for notes does not match its type.');
		expect(onsubmit).not.toHaveBeenCalled();
		await fireEvent.input(screen.getByRole('textbox', { name: 'notes (json)' }), {
			target: { value: '{"lines":["one"]}' },
		});
		await fireEvent.click(screen.getByRole('button', { name: 'Add' }));
		expect(onsubmit).toHaveBeenCalledWith({
			decision: { choice: 'revise', fields: { notes: { lines: ['one'] }, count: 2 } },
		});
	});

	it('refuses non-finite signal data', async () => {
		const onsubmit = vi.fn();
		render(WorkflowFixtureForm, {
			formId: 'signal-form',
			accepts: ['signal'],
			choices: [],
			signals: { found: { label: 'text' } },
			submitLabel: 'Add',
			onsubmit,
		});
		await fireEvent.input(screen.getByRole('textbox', { name: 'Item key' }), { target: { value: 'item-1' } });
		await fireEvent.input(screen.getByRole('textbox', { name: 'Data (JSON object)' }), { target: { value: '{"label":1e999}' } });
		await fireEvent.click(screen.getByRole('button', { name: 'Add' }));
		expect(screen.getByRole('alert').textContent).toBe(
			'Signal data must be finite and at most 32 levels deep.',
		);
		expect(onsubmit).not.toHaveBeenCalled();
	});

	it('applies the nesting limit to each signal field value, as the server does', async () => {
		const onsubmit = vi.fn();
		render(WorkflowFixtureForm, {
			formId: 'signal-depth-form',
			accepts: ['signal'],
			choices: [],
			signals: { found: { label: 'json' } },
			submitLabel: 'Add',
			onsubmit,
		});
		const data = screen.getByRole('textbox', { name: 'Data (JSON object)' });
		await fireEvent.input(screen.getByRole('textbox', { name: 'Item key' }), { target: { value: 'item-1' } });
		await fireEvent.input(data, {
			target: { value: JSON.stringify({ label: nested(WORKFLOW_DATA_MAX_DEPTH + 1) }) },
		});
		await fireEvent.click(screen.getByRole('button', { name: 'Add' }));
		expect(screen.getByRole('alert').textContent).toBe(
			'Signal data must be finite and at most 32 levels deep.',
		);
		expect(onsubmit).not.toHaveBeenCalled();
		const accepted = { label: nested(WORKFLOW_DATA_MAX_DEPTH) };
		await fireEvent.input(data, { target: { value: JSON.stringify(accepted) } });
		await fireEvent.click(screen.getByRole('button', { name: 'Add' }));
		expect(onsubmit).toHaveBeenCalledWith({ signal: { signalId: 'found', key: 'item-1', data: accepted } });
	});
});
