import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { WorkflowSchema } from '$shared/workflow-types';
import WorkflowLaunchInputsTestHost from './WorkflowLaunchInputsTestHost.svelte';
import { remoteExecutor } from '$lib/executors/__tests__/fixtures.js';
import WorkflowLaunchInputs from '../WorkflowLaunchInputs.svelte';

const SCHEMA: WorkflowSchema = {
	topic: 'text',
	review_count: 'number',
	dry_run: 'boolean',
	payload: 'json',
};

type Options = {
	schema?: WorkflowSchema;
	values?: Record<string, string>;
	disabled?: boolean;
	invalidField?: string;
};

function renderInputs(options: Options = {}) {
	const props = {
		schema: options.schema ?? SCHEMA,
		values: options.values ?? {},
		disabled: options.disabled ?? false,
		onchange: vi.fn(),
	};
	const view = render(WorkflowLaunchInputs, {
		...props,
		...(options.invalidField === undefined ? {} : { invalidField: options.invalidField }),
	});
	return { onchange: props.onchange, props, view };
}

function fieldset(): HTMLFieldSetElement {
	const element = document.querySelector<HTMLFieldSetElement>(
		'fieldset[data-workflow-launch-inputs]',
	);
	if (!element) throw new Error('The inputs fieldset is not rendered');
	return element;
}

type FieldControl = HTMLInputElement | HTMLSelectElement | HTMLTextAreaElement;

function controls(): FieldControl[] {
	return [...fieldset().querySelectorAll<FieldControl>('[data-workflow-launch-input]')];
}

function topicField(): HTMLTextAreaElement {
	return screen.getByRole<HTMLTextAreaElement>('textbox', { name: 'topic (text)' });
}

function payloadField(): HTMLTextAreaElement {
	return screen.getByRole<HTMLTextAreaElement>('textbox', { name: 'payload (json)' });
}

afterEach(cleanup);

describe('WorkflowLaunchInputs', () => {
	it('allows offline mock model records only in simulation', async () => {
		const onchange = vi.fn();
		const view = render(WorkflowLaunchInputsTestHost, { simulation: true, onchange });
		expect(screen.getByRole('button', { name: 'Choose a model' })).toHaveProperty('disabled', true);
		const raw = screen.getByRole('textbox', { name: 'reviewer (JSON)' });
		await fireEvent.input(raw, { target: { value: '{}' } });
		expect(raw.getAttribute('aria-invalid')).toBe('true');
		const value = JSON.stringify({
			kind: 'model',
			executorId: remoteExecutor.id,
			agentId: 'codex',
			model: 'test',
			apiProviderId: null,
			modelEndpointId: null,
			thinkingMode: null,
		});
		await fireEvent.input(raw, { target: { value } });
		expect(raw.getAttribute('aria-invalid')).toBeNull();
		expect(onchange).toHaveBeenLastCalledWith('reviewer', value);
		await view.rerender({ simulation: false, onchange });
		expect(screen.queryByRole('textbox', { name: 'reviewer (JSON)' })).toBeNull();
		expect(screen.getByRole('textbox', { name: 'instructions (text)' }).tagName).toBe('TEXTAREA');
	});

	it('renders nothing when the schema declares no fields', () => {
		renderInputs({ schema: {} });
		expect(document.querySelector('[data-workflow-launch-inputs]')).toBeNull();
	});

	it('names every control with its field and type in schema order', () => {
		renderInputs();

		expect(fieldset().tagName).toBe('FIELDSET');
		expect(controls().map((control) => control.dataset.workflowLaunchInput)).toEqual([
			'topic',
			'review_count',
			'dry_run',
			'payload',
		]);
		expect(fieldset().querySelector('legend')?.textContent).toBe('Inputs');

		expect(screen.getByRole('textbox', { name: 'topic (text)' }).tagName).toBe('TEXTAREA');
		const count = screen.getByRole('spinbutton', { name: 'review_count (number)' });
		expect(count.tagName).toBe('INPUT');
		expect(count.getAttribute('inputmode')).toBe('decimal');
		expect(screen.getByRole('checkbox', { name: 'dry_run (boolean)' }).tagName).toBe('INPUT');
		expect(screen.getByRole('textbox', { name: 'payload (json)' }).tagName).toBe('TEXTAREA');
	});

	it('identifies snake case fields by the start of their accessible name', () => {
		renderInputs({ schema: { first_value: 'text', second_value: 'number' } });

		expect(screen.getByRole('textbox', { name: /^first_value\b/ }).tagName).toBe('TEXTAREA');
		expect(screen.getByRole('spinbutton', { name: /^second_value\b/ }).tagName).toBe('INPUT');
		expect(screen.queryByRole('textbox', { name: /^value\b/ })).toBeNull();
	});

	it('pairs each label with its control and keeps the name prominent and the type muted', () => {
		renderInputs();

		const label = topicField().labels?.item(0);
		expect(label?.textContent).toBe('topic (text)');
		expect(label?.htmlFor).toBe(topicField().id);
		const [name, type] = [...(label?.children ?? [])];
		expect(name?.textContent).toBe('topic');
		expect(name?.classList.contains('font-medium')).toBe(true);
		expect(type?.textContent).toBe(' (text)');
		expect(type?.classList.contains('text-muted-foreground')).toBe(true);

		for (const control of controls()) {
			const name = control.dataset.workflowLaunchInput ?? '';
			expect(control.labels?.length).toBe(1);
			expect(control.labels?.item(0)?.textContent).toBe(`${name} (${SCHEMA[name]})`);
		}
	});

	it('stacks text and JSON labels above their full-width editors', () => {
		renderInputs();
		for (const field of [topicField(), payloadField()]) {
			const row = field.labels?.item(0)?.parentElement;
			expect(row?.classList.contains('grid')).toBe(true);
			expect(row?.className).not.toContain('grid-cols-');
		}
	});

	it('edits text in an autosizing multiline textarea and keeps line breaks and Enter', async () => {
		const { onchange } = renderInputs();

		const topic = topicField();
		expect(topic.classList.contains('content-sized-textarea')).toBe(true);
		expect(topic.classList.contains('min-h-[4.875rem]')).toBe(true);
		expect(topic.classList.contains('max-h-[min(40dvh,12.5rem)]')).toBe(true);
		expect(topic.getAttribute('wrap')).not.toBe('off');

		await fireEvent.input(topic, { target: { value: 'First line\nSecond line' } });
		expect(onchange).toHaveBeenLastCalledWith('topic', 'First line\nSecond line');
		expect(await fireEvent.keyDown(topic, { key: 'Enter' })).toBe(true);
		expect(onchange).toHaveBeenCalledTimes(1);
	});

	it('edits JSON in a monospace textarea without spell check or auto-capitalization', async () => {
		const { onchange } = renderInputs();

		const payload = payloadField();
		expect(payload.classList.contains('font-mono')).toBe(true);
		expect(payload.classList.contains('content-sized-textarea')).toBe(true);
		expect(payload.getAttribute('spellcheck')).toBe('false');
		expect(payload.getAttribute('autocapitalize')).toBe('off');
		expect(topicField().classList.contains('font-mono')).toBe(false);
		expect(topicField().getAttribute('spellcheck')).toBeNull();
		expect(topicField().getAttribute('autocapitalize')).toBeNull();

		await fireEvent.input(payload, { target: { value: '{"items":[null]}' } });
		expect(onchange).toHaveBeenLastCalledWith('payload', '{"items":[null]}');
	});

	it('passes numbers through unchanged so their type can be judged', async () => {
		const { onchange } = renderInputs();

		const count = screen.getByRole<HTMLInputElement>('spinbutton', {
			name: 'review_count (number)',
		});
		await fireEvent.input(count, { target: { value: '3.5' } });
		expect(onchange).toHaveBeenLastCalledWith('review_count', '3.5');
		await fireEvent.input(count, { target: { value: 'three' } });
		expect(onchange).toHaveBeenLastCalledWith('review_count', '');
	});

	it('reports both checkbox states', async () => {
		const { onchange } = renderInputs();
		const dryRun = screen.getByRole<HTMLInputElement>('checkbox', { name: 'dry_run (boolean)' });
		expect(dryRun.checked).toBe(false);
		await fireEvent.click(dryRun);
		expect(onchange).toHaveBeenLastCalledWith('dry_run', 'true');
		await fireEvent.click(dryRun);
		expect(onchange).toHaveBeenLastCalledWith('dry_run', 'false');
	});

	it('shows the provided values in every control', async () => {
		const { view, props } = renderInputs();
		expect(topicField().value).toBe('');
		expect(
			screen.getByRole<HTMLInputElement>('checkbox', { name: 'dry_run (boolean)' }).checked,
		).toBe(false);

		await view.rerender({
			...props,
			values: {
				topic: 'Release notes\nSecond line',
				review_count: '4',
				dry_run: 'false',
				payload: '{"a":1}',
			},
		});

		expect(topicField().value).toBe('Release notes\nSecond line');
		expect(
			screen.getByRole<HTMLInputElement>('spinbutton', { name: 'review_count (number)' }).value,
		).toBe('4');
		expect(
			screen.getByRole<HTMLInputElement>('checkbox', { name: 'dry_run (boolean)' }).checked,
		).toBe(false);
		expect(payloadField().value).toBe('{"a":1}');
	});

	it('shows a type error under its own control and links it accessibly', () => {
		renderInputs({ values: { payload: '{' }, invalidField: 'payload' });

		const payload = payloadField();
		const message = document.querySelector<HTMLElement>('[data-workflow-launch-input-invalid]');
		expect(message?.dataset.workflowLaunchInputInvalid).toBe('payload');
		expect(message?.getAttribute('role')).toBe('alert');
		expect(message?.textContent).toContain('payload');
		expect(message?.parentElement).toBe(payload.parentElement);
		expect(message?.previousElementSibling).toBe(payload);

		expect(payload.getAttribute('aria-invalid')).toBe('true');
		expect(document.getElementById(payload.getAttribute('aria-describedby') ?? '')).toBe(message);
	});

	it('leaves valid fields unmarked', () => {
		renderInputs({ values: { payload: '{' }, invalidField: 'payload' });

		for (const control of controls().filter((control) => control !== payloadField())) {
			expect(control.getAttribute('aria-invalid')).toBeNull();
			expect(control.getAttribute('aria-describedby')).toBeNull();
		}
	});

	it('shows no type error while no touched field is invalid', async () => {
		const { view, props } = renderInputs({ invalidField: 'not_declared' });
		expect(document.querySelector('[data-workflow-launch-input-invalid]')).toBeNull();
		expect(document.querySelector('[aria-invalid]')).toBeNull();

		await view.rerender({ ...props, values: { payload: '{' }, invalidField: 'payload' });
		expect(payloadField().getAttribute('aria-invalid')).toBe('true');

		await view.rerender({ ...props, values: { payload: '{}' }, invalidField: undefined });
		expect(document.querySelector('[data-workflow-launch-input-invalid]')).toBeNull();
		expect(payloadField().getAttribute('aria-invalid')).toBeNull();
		expect(payloadField().getAttribute('aria-describedby')).toBeNull();
	});

	it('disables every control while disabled', async () => {
		const { view, props } = renderInputs();
		expect(fieldset().disabled).toBe(false);

		await view.rerender({ ...props, disabled: true });
		expect(fieldset().disabled).toBe(true);

		await view.rerender({ ...props, disabled: false });
		expect(fieldset().disabled).toBe(false);
	});
});
