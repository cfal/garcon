import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { JsonValue } from '$shared/json';
import { WORKFLOW_DATA_MAX_DEPTH } from '$lib/workflows/fields/workflow-field-values.js';
import { isWorkflowTurnReceipt } from '$shared/workflow-types';
import {
	isSimulatedWorkflowChatId,
	isSimulatedWorkflowTurnId,
} from '$lib/workflows/simulation/workflow-simulated-chat-address.js';
import { simulateResponse, validateResponse } from '$lib/workflows/__tests__/workflow-fixtures.js';
import { workflowWorkspaceHarness } from '$lib/workflows/__tests__/workflow-workspace-harness.js';
import WorkflowSimulationPending from '../WorkflowSimulationPending.svelte';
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

	it('uses the pending action to prefill a Shell receipt for a nonblocking start', async () => {
		const { workspace } = workflowWorkspaceHarness({
			validate: async ({ draftRevision }) =>
				validateResponse({
					draftRevision,
					program: {
						name: 'Shell',
						inputs: {},
						actions: [{ id: 'command', kind: 'shell', settings: {}, choices: [], signals: {} }],
					},
				}),
			simulate: async ({ draftRevision }) =>
				simulateResponse({
					draftRevision,
					status: 'awaiting-fixture',
					trace: [],
					pending: [
						{
							operationId: 'sim/42',
							branchPath: [],
							actionId: 'command',
							occurrence: 1,
							kind: 'start-agent',
							choices: [],
							accepts: ['receipt', 'refused'],
						},
					],
				}),
		});
		try {
			workspace.setOwner('owner');
			const session = workspace.createDraft();
			await session.validation.flush();
			await session.simulation.run();
			render(WorkflowSimulationPending, { session, traceId: 'pending' });
			await fireEvent.click(screen.getByRole('button', { name: 'Add response and continue' }));
			expect(session.scenario.fixtures.at(-1)?.observation).toEqual({
				receipt: {
					receipt: {
						kind: 'shell',
						chatId: 'sim:sim/42:1',
						turnId: 'sim-turn:sim/42:1',
						receiptId: 'sim-receipt:sim/42:1',
						delivery: 'started',
					},
				},
			});
		} finally {
			workspace.destroy();
		}
	});

	it('submits distinct bounded Shell receipts and matching turns for long operation IDs', async () => {
		const prefix = 'sim/' + 'x'.repeat(115);
		const ids = new Set<string>();
		for (const operationId of [prefix + '1', prefix + '2']) {
			const onsubmit = vi.fn();
			const form = render(WorkflowFixtureForm, {
				formId: operationId,
				operationId,
				turnKind: 'shell',
				accepts: ['receipt', 'refused'],
				choices: [],
				submitLabel: 'Continue',
				onsubmit,
			});
			await fireEvent.click(screen.getByRole('button', { name: 'Continue' }));
			const receipt = onsubmit.mock.calls[0][0].receipt.receipt;
			expect(isWorkflowTurnReceipt(receipt)).toBe(true);
			expect(receipt.kind).toBe('shell');
			expect(isSimulatedWorkflowChatId(receipt.chatId)).toBe(true);
			expect(isSimulatedWorkflowTurnId(receipt.turnId)).toBe(true);
			for (const id of [receipt.receiptId, receipt.chatId, receipt.turnId]) {
				expect(ids.has(id)).toBe(false);
				ids.add(id);
			}
			form.unmount();

			const read = render(WorkflowFixtureForm, {
				formId: 'read',
				operationId: operationId + '/read',
				workspaceIntent: { receipt },
				accepts: ['turn'],
				choices: [],
				submitLabel: 'Continue',
				onsubmit,
			});
			await fireEvent.click(screen.getByRole('button', { name: 'Continue' }));
			expect(onsubmit.mock.calls[1][0].turn.result).toMatchObject({
				kind: 'shell',
				chatId: receipt.chatId,
				turnId: receipt.turnId,
				delivery: receipt.delivery,
				status: 'completed',
				exitCode: 0,
			});
			read.unmount();
		}
	});

	it('preserves the requested chat when a blocking resume needs a short turn ID', async () => {
		const onsubmit = vi.fn();
		const chatId = 'sim:sim/1:1';
		render(WorkflowFixtureForm, {
			formId: 'resume',
			operationId: 'sim/' + 'a'.repeat(120),
			workspaceIntent: { chat_id: chatId },
			accepts: ['turn'],
			choices: [],
			submitLabel: 'Continue',
			onsubmit,
		});
		await fireEvent.click(screen.getByRole('button', { name: 'Continue' }));
		const result = onsubmit.mock.calls[0][0].turn.result;
		expect(result).toMatchObject({ kind: 'chat', chatId, delivery: 'started' });
		expect(isSimulatedWorkflowTurnId(result.turnId)).toBe(true);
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
