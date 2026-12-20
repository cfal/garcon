import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import { afterEach, expect, it, vi } from 'vitest';
import WorkflowRunDefaultsTestHost from './WorkflowRunDefaultsTestHost.svelte';

afterEach(cleanup);

it('keeps the open model picker on its original executor when workspace selection changes', async () => {
	const onchange = vi.fn();
	const host = render(WorkflowRunDefaultsTestHost, { executorId: 'local', onchange });
	await fireEvent.click(screen.getByRole('button', { name: 'Run defaults' }));
	await host.rerender({ executorId: 'other', onchange });
	expect(screen.getByText('Agent and model · Executor: Local')).toBeTruthy();
	await fireEvent.click(screen.getByRole('button', { name: 'Use launch agent' }));
	expect(await screen.findByRole('button', { name: /^Codex\b/ })).toBeTruthy();
	expect(onchange).not.toHaveBeenCalled();
});

it('keeps provider bypass independent from the Script restriction and applies only on Done', async () => {
	const onchange = vi.fn();
	render(WorkflowRunDefaultsTestHost, { defaults: { agentId: 'claude', model: 'example' }, onchange });
	await fireEvent.click(screen.getByRole('button', { name: 'Run defaults' }));
	expect(document.querySelector('[data-slot="model-selector-trigger"]')).toBeTruthy();
	await fireEvent.change(screen.getByRole('combobox', { name: 'Provider permissions' }), { target: { value: 'bypassPermissions' } });
	await fireEvent.change(screen.getByRole('combobox', { name: 'Garcon Script restriction' }), { target: { value: 'read-only' } });
	expect(onchange).not.toHaveBeenCalled();
	await fireEvent.click(screen.getByRole('button', { name: 'Done' }));
	expect(onchange.mock.calls[0][0]).toMatchObject({
		agentId: 'claude',
		model: 'example',
		permissionMode: 'bypassPermissions',
		scriptPermissions: { mode: 'custom', rules: { read_chat: 'allow', start_chat: 'deny' } },
	});
});

it('shows inheritance without committing the first catalog agent when editing only permissions', async () => {
	const onchange = vi.fn();
	render(WorkflowRunDefaultsTestHost, { onchange });
	await fireEvent.click(screen.getByRole('button', { name: 'Run defaults' }));
	const picker = screen.getByRole('button', { name: 'Use launch agent' });
	expect(picker.title).toBe('Use launch agent');
	expect(picker.textContent).not.toMatch(/Claude|Opus/);
	await fireEvent.change(screen.getByRole('combobox', { name: 'Provider permissions' }), { target: { value: 'plan' } });
	await fireEvent.click(screen.getByRole('button', { name: 'Done' }));
	expect(onchange.mock.calls[0][0]).toStrictEqual({ permissionMode: 'plan' });
});

it('shows an inherited model for an explicit agent and clears the agent on reset', async () => {
	const onchange = vi.fn();
	render(WorkflowRunDefaultsTestHost, { defaults: { agentId: 'claude' }, onchange });
	await fireEvent.click(screen.getByRole('button', { name: 'Run defaults' }));
	expect(screen.getByRole('button', { name: /Default model/ }).textContent).not.toContain('Opus');
	await fireEvent.click(screen.getByRole('button', { name: 'Reset defaults' }));
	expect(screen.getByRole('button', { name: 'Use launch agent' })).toBeTruthy();
	await fireEvent.click(screen.getByRole('button', { name: 'Done' }));
	expect(onchange).toHaveBeenCalledWith({});
});

it('commits the first Codex model with default effort and preserves it after reopening', async () => {
	const onchange = vi.fn();
	const host = render(WorkflowRunDefaultsTestHost, { onchange });
	await fireEvent.click(screen.getByRole('button', { name: 'Run defaults' }));
	await fireEvent.click(screen.getByRole('button', { name: 'Use launch agent' }));
	await fireEvent.click(await screen.findByRole('button', { name: /^Codex\b/ }));
	await fireEvent.click(await screen.findByRole('option', { name: /GPT-5.5/ }));
	await fireEvent.click(screen.getByRole('button', { name: /^Default Provider default effort/ }));
	expect(document.querySelector('[data-slot="model-selector-trigger"]')?.textContent).toContain('GPT-5.5');
	await fireEvent.change(screen.getByRole('combobox', { name: 'Garcon Script restriction' }), { target: { value: 'off' } });
	await fireEvent.click(screen.getByRole('button', { name: 'Done' }));
	const defaults = onchange.mock.calls[0][0];
	expect(defaults).toMatchObject({ agentId: 'codex', model: 'gpt-5.5', thinkingMode: 'none', scriptPermissions: { mode: 'off' } });
	host.unmount();
	render(WorkflowRunDefaultsTestHost, { defaults, onchange });
	await fireEvent.click(screen.getByRole('button', { name: 'Run defaults' }));
	expect(document.querySelector('[data-slot="model-selector-trigger"]')?.textContent).toContain('GPT-5.5');
	await fireEvent.change(screen.getByRole('combobox', { name: 'Provider permissions' }), { target: { value: 'plan' } });
	await fireEvent.click(screen.getByRole('button', { name: 'Done' }));
	expect(onchange.mock.calls[1][0]).toEqual({ ...defaults, permissionMode: 'plan' });
});
