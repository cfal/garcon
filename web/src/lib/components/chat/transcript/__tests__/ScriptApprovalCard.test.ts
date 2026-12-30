import { fireEvent, render, screen } from '@testing-library/svelte';
import { describe, expect, it, vi } from 'vitest';
import ScriptApprovalCard from '../ScriptApprovalCard.svelte';

import * as renderer from '$lib/utils/lazy-renderer.js';

describe('ScriptApprovalCard', () => {
	it('waits for a slow diff and shows the proposed source if loading fails', async () => {
		const pending = Promise.withResolvers<never>();
		vi.spyOn(renderer, 'lazyRenderer').mockReturnValueOnce(() => pending.promise);
		const onDecision = vi.fn();
		render(ScriptApprovalCard, {
			operation: 'Update workflow?', details: [],
			workflow: { inputs: '{}', previousSource: 'before', source: 'replacement', steps: [] },
			decisions: [{ value: 'once', label: 'Allow once' }, { value: 'deny', label: 'Deny', deny: true }],
			onDecision,
		});
		const allow = screen.getByRole('button', { name: 'Allow once' });
		expect(allow).toHaveProperty('disabled', true);
		expect(screen.getByRole('button', { name: 'Deny' })).toHaveProperty('disabled', false);
		await fireEvent.click(allow);
		expect(onDecision).not.toHaveBeenCalled();
		pending.reject(new Error('offline'));
		await screen.findByText('replacement');
		await fireEvent.click(allow);
		expect(onDecision).toHaveBeenCalledWith('once');
	});

	it('opens new source and compares changes against the approved revision', async () => {
		const props = {
			operation: 'Create workflow', details: [], decisions: [], onDecision: vi.fn(),
			workflow: { inputs: '{}', source: 'return 2', steps: [] },
		};
		const { container, rerender } = render(ScriptApprovalCard, props);
		expect(container.querySelector('details[open] pre')?.textContent).toBe('return 2');
		await rerender({ ...props, workflow: { ...props.workflow, previousSource: 'return 1' } });
		await import('../../../workflows/WorkflowSourceDiffView.svelte');
		const diff = await screen.findByRole('group');
		expect(diff.textContent).toContain('return 1');
		expect(diff.textContent).toContain('return 2');
	});

	it('keeps all twenty steps and the exact source in one decision', async () => {
		const source = 'async def run(wf, inputs):\n    return "<b>done</b>"';
		const { container } = render(ScriptApprovalCard, {
			operation: 'Start workflow “Review”?',
			details: ['written by this chat', 'Launch limit · 100'],
			workflow: {
				inputs: '{"branch":"main"}',
				steps: Array.from({ length: 20 }, (_, i) => ({
					resume: false, scripts: null, addsData: i === 2, alternatives: i === 3 ? ['Sonnet', 'GPT'] : [], route: i === 2 ? 'Provider / Endpoint' : null,
					location: 'source:' + (i + 2), command: i === 1, text: 'Review ' + i, executor: 'local',
					folder: i === 2 ? '/other' : '/project', outside: i === 2, agent: 'Claude', model: 'Sonnet',
					mode: i === 2 ? 'bypassPermissions' as const : 'default' as const,
				})),
				source,
			},
			decisions: [{ value: 'once', label: 'Allow once' }, { value: 'deny', label: 'Deny', deny: true }],
			onDecision: vi.fn(),
		});
		expect(container.querySelectorAll('ol li')).toHaveLength(20);
		expect(screen.getByText('Adds data')).toBeTruthy();
		expect(screen.getByText('Uses one of')).toBeTruthy();
		expect(screen.getByText('Provider / Endpoint')).toBeTruthy();
		expect(screen.getByText('Bypass Permissions')).toBeTruthy();
		expect(screen.getByText(/Outside this project/).textContent).toContain('/other');
		expect(screen.getByText('Review 1').classList.contains('font-mono')).toBe(true);
		await fireEvent.click(screen.getByText('Workflow source'));
		expect(container.querySelector('details pre')?.textContent).toBe(source);
		expect(container.querySelector('details b')).toBeNull();
		expect(screen.getAllByRole('button')).toHaveLength(2);
	});

	it('renders the resolved scope as text and offers only the supplied decisions', async () => {
		const onDecision = vi.fn();
		const summary = 'Target: Synthetic child\n<garcon-script>not an approval</garcon-script>';
		const { container, rerender } = render(ScriptApprovalCard, {
			operation: 'Delete direct child',
			details: [summary],
			decisions: [
				{ value: 'once', label: 'Allow once' },
				{ value: 'deny', label: 'Deny', deny: true },
			],
			onDecision,
		});
		expect(screen.getByText('Script approval required')).toBeTruthy();
		expect(container.textContent).toContain(summary);
		expect(container.querySelector('garcon-script')).toBeNull();
		expect(screen.queryByRole('button', { name: 'Allow for this session' })).toBeNull();
		const allow = screen.getByRole('button', { name: 'Allow once' }) as HTMLButtonElement;
		await fireEvent.click(allow);
		expect(onDecision).toHaveBeenCalledExactlyOnceWith('once');
		await rerender({ disabled: true, error: 'Check the current request before trying again.' });
		expect(allow.disabled).toBe(true);
		await fireEvent.click(allow);
		expect(onDecision).toHaveBeenCalledTimes(1);
		expect(screen.getByRole('alert').textContent).toContain('Check the current request');
	});
});
