import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/svelte';
import { afterEach, expect, it, vi } from 'vitest';
import WorkflowRunDefaultsTestHost from './WorkflowRunDefaultsTestHost.svelte';

import { remoteExecutor } from '$lib/executors/__tests__/fixtures.js';
import { CATALOG_INSTANCE_HEADER } from '$shared/model-catalog';
import { nativeCatalogAgent } from '../../../../test/model-catalog';

afterEach(() => {
	cleanup();
	vi.unstubAllGlobals();
});

const codex = { kind: 'model', executorId: 'local', agentId: 'codex', model: 'gpt-5.5', thinkingMode: 'none', apiProviderId: null, modelEndpointId: null } as const;

const claude = { ...codex, agentId: 'claude', model: 'opus', thinkingMode: null };

it('discovers a cold worker once for independent model prefills', async () => {
	const response = Promise.withResolvers<Response>();
	const fetch = vi.fn().mockReturnValue(response.promise);
	vi.stubGlobal('fetch', fetch);
	const onchange = vi.fn();
	render(WorkflowRunDefaultsTestHost, {
		program: {
			name: 'Review',
			inputs: { reviewer: 'model', shared: 'model' },
			actions: [],
		},
		defaults: { inputDefaults: { reviewer: { ...codex, executorId: remoteExecutor.id, thinkingMode: null }, shared: codex } },
		onchange,
	});
	await fireEvent.click(screen.getByRole('button', { name: 'Run defaults' }));
	const picker = within(screen.getByRole('group', { name: 'reviewer' }));
	const trigger = picker.getByRole('button', { name: /gpt-5.5/ });
	expect(trigger).toHaveProperty('disabled', true);
	expect(fetch).toHaveBeenCalledTimes(1);
	expect(String(fetch.mock.calls[0][0])).toContain(remoteExecutor.id);
	response.resolve(Response.json({
		catalog: { agents: [
			nativeCatalogAgent('codex', [{ value: 'gpt-5.5', label: 'Worker model' }]),
			nativeCatalogAgent('claude', [{ value: 'opus', label: 'Other model' }]),
		] },
	}, { headers: { [CATALOG_INSTANCE_HEADER]: remoteExecutor.instanceId } }));
	await waitFor(() => expect(trigger).toHaveProperty('disabled', false));
	await fireEvent.click(trigger);
	expect(await screen.findByRole('option', { name: /Worker model/ })).toBeTruthy();
	expect(fetch).toHaveBeenCalledTimes(1);
	expect(onchange).not.toHaveBeenCalled();
});

it('keeps the open model picker on its original executor when workspace selection changes', async () => {
	const onchange = vi.fn();
	const host = render(WorkflowRunDefaultsTestHost, { executorId: 'local', onchange });
	await fireEvent.click(screen.getByRole('button', { name: 'Run defaults' }));
	await host.rerender({ executorId: 'other', onchange });
	expect(screen.getAllByRole('combobox', { name: 'Executor' })[0]).toHaveProperty('value', 'local');
	await fireEvent.click(screen.getByRole('button', { name: 'Choose a model' }));
	expect(await screen.findByRole('button', { name: /^Codex\b/ })).toBeTruthy();
	expect(onchange).not.toHaveBeenCalled();
});

it('keeps provider bypass independent from the Script restriction and applies only on Done', async () => {
	const onchange = vi.fn();
	render(WorkflowRunDefaultsTestHost, { defaults: { modelSpec: claude }, onchange });
	await fireEvent.click(screen.getByRole('button', { name: 'Run defaults' }));
	expect(document.querySelector('[data-slot="model-selector-trigger"]')).toBeTruthy();
	await fireEvent.change(screen.getByRole('combobox', { name: 'Provider permissions' }), { target: { value: 'bypassPermissions' } });
	await fireEvent.change(screen.getByRole('combobox', { name: 'Garcon Script restriction' }), { target: { value: 'read-only' } });
	expect(onchange).not.toHaveBeenCalled();
	await fireEvent.click(screen.getByRole('button', { name: 'Done' }));
	expect(onchange.mock.calls[0][0]).toMatchObject({
		modelSpec: claude,
		permissionMode: 'bypassPermissions',
		scriptPermissions: 'read-only',
	});
});

it('stores named presets by name and deletes scriptPermissions for executor rules', async () => {
	const onchange = vi.fn();
	render(WorkflowRunDefaultsTestHost, { defaults: { scriptPermissions: 'off' }, onchange });
	await fireEvent.click(screen.getByRole('button', { name: 'Run defaults' }));
	const select = screen.getByRole('combobox', { name: 'Garcon Script restriction' });
	expect(Array.from((select as HTMLSelectElement).options).map((option) => option.textContent)).toEqual([
		'Use executor rules', 'Off', 'Read-only', 'Standard', 'Privileged',
	]);
	await fireEvent.change(select, { target: { value: 'privileged' } });
	await fireEvent.click(screen.getByRole('button', { name: 'Done' }));
	expect(onchange).toHaveBeenLastCalledWith({ scriptPermissions: 'privileged' });

	await fireEvent.click(screen.getByRole('button', { name: 'Run defaults' }));
	await fireEvent.change(screen.getByRole('combobox', { name: 'Garcon Script restriction' }), { target: { value: 'executor' } });
	await fireEvent.click(screen.getByRole('button', { name: 'Done' }));
	expect(onchange.mock.lastCall?.[0]).toStrictEqual({});
});

it('shows inheritance without committing the first catalog agent when editing only permissions', async () => {
	const onchange = vi.fn();
	render(WorkflowRunDefaultsTestHost, { onchange });
	await fireEvent.click(screen.getByRole('button', { name: 'Run defaults' }));
	const picker = screen.getByRole('button', { name: 'Choose a model' });
	expect(picker.textContent).toContain('Choose a model');
	expect(picker.textContent).not.toMatch(/Claude|Opus/);
	await fireEvent.change(screen.getByRole('combobox', { name: 'Provider permissions' }), { target: { value: 'plan' } });
	await fireEvent.click(screen.getByRole('button', { name: 'Done' }));
	expect(onchange.mock.calls[0][0]).toStrictEqual({ permissionMode: 'plan' });
});

it('shows one path label per project and preserves separate default and input paths', async () => {
	const projectSpec = { kind: 'project', executorId: 'local', projectPath: '/default' } as const;
	const project = { ...projectSpec, projectPath: '/input' };
	const onchange = vi.fn();
	render(WorkflowRunDefaultsTestHost, {
		program: { name: 'Review', inputs: { project: 'project' }, actions: [] },
		defaults: { projectSpec, inputDefaults: { project } },
		onchange,
	});
	await fireEvent.click(screen.getByRole('button', { name: 'Run defaults' }));
	for (const [name, path] of [['Project Path', '/default'], ['project', '/input']]) {
		const group = screen.getByRole('group', { name });
		expect(group.querySelector('legend')?.classList.contains('sr-only')).toBe(true);
		expect(within(group).getByRole('textbox', { name: 'Project Path' })).toHaveProperty('value', path);
	}
	await fireEvent.click(screen.getByRole('button', { name: 'Done' }));
	expect(onchange).toHaveBeenCalledWith({ projectSpec, inputDefaults: { project } });
});

async function selectRemoteExecutors() {
	vi.stubGlobal('fetch', vi.fn().mockReturnValue(Promise.withResolvers<Response>().promise));
	for (const select of screen.getAllByRole('combobox', { name: 'Executor' })) {
		await fireEvent.change(select, { target: { value: remoteExecutor.id } });
	}
}

function executorValues() {
	return screen.getAllByRole('combobox', { name: 'Executor' }).map((select) => (select as HTMLSelectElement).value);
}

it('discards pending executors and binds the next project to the workspace after reset', async () => {
	const onchange = vi.fn();
	render(WorkflowRunDefaultsTestHost, {
		program: { name: 'Review', inputs: { reviewer: 'model', repo: 'project' }, actions: [] },
		defaults: { modelSpec: codex, projectSpec: { kind: 'project', executorId: 'local', projectPath: '/app' } },
		onchange,
	});
	await fireEvent.click(screen.getByRole('button', { name: 'Run defaults' }));
	await selectRemoteExecutors();
	const path = () => within(screen.getByRole('group', { name: 'Project Path' })).getByRole('textbox');
	await fireEvent.input(path(), { target: { value: '/remote/app' } });
	expect(executorValues()).toEqual(Array(4).fill(remoteExecutor.id));
	await fireEvent.click(screen.getByRole('button', { name: 'Reset defaults' }));
	expect(executorValues()).toEqual(Array(4).fill('local'));
	expect(screen.queryAllByRole('button', { name: 'Clear' })).toHaveLength(0);
	expect(path()).toHaveProperty('value', '');
	await fireEvent.input(path(), { target: { value: '/local/app' } });
	await fireEvent.click(screen.getByRole('button', { name: 'Done' }));
	expect(onchange).toHaveBeenCalledWith({
		projectSpec: { kind: 'project', executorId: 'local', projectPath: '/local/app' },
	});
});

it('isolates model and project executors between decisions with identical field names', async () => {
	const fields = { reviewer: 'model', repo: 'project' } as const;
	render(WorkflowRunDefaultsTestHost, {
		fixture: {
			formId: 'question', liveDecision: true, accepts: ['decision'],
			choices: [{ id: 'first', fields }, { id: 'second', fields }],
			submitLabel: 'Submit', onsubmit: vi.fn(),
		},
	});
	await fireEvent.click(screen.getByRole('radio', { name: 'first' }));
	await selectRemoteExecutors();
	await fireEvent.input(screen.getByRole('textbox'), { target: { value: '/remote/app' } });
	expect(executorValues()).toEqual([remoteExecutor.id, remoteExecutor.id]);
	await fireEvent.click(screen.getByRole('radio', { name: 'second' }));
	expect(executorValues()).toEqual(['local', 'local']);
	expect(screen.getByRole('textbox')).toHaveProperty('value', '');
});

it('resets model and project defaults together', async () => {
	const onchange = vi.fn();
	render(WorkflowRunDefaultsTestHost, { defaults: { modelSpec: codex, projectSpec: {kind: 'project', executorId: 'local', projectPath: '/app'} }, onchange });
	await fireEvent.click(screen.getByRole('button', { name: 'Run defaults' }));
	expect(screen.getByDisplayValue('/app')).toBeTruthy();
	await fireEvent.click(screen.getByRole('button', { name: 'Reset defaults' }));
	expect(screen.getByRole('button', { name: 'Choose a model' })).toBeTruthy();
	await fireEvent.click(screen.getByRole('button', { name: 'Done' }));
	expect(onchange).toHaveBeenCalledWith({});
});

	it('commits the first Codex model with default effort and preserves it after reopening', async () => {
	const onchange = vi.fn();
	const host = render(WorkflowRunDefaultsTestHost, { onchange });
	await fireEvent.click(screen.getByRole('button', { name: 'Run defaults' }));
	await fireEvent.click(screen.getByRole('button', { name: 'Choose a model' }));
	await fireEvent.click(await screen.findByRole('button', { name: /^Codex\b/ }));
	await fireEvent.click(await screen.findByRole('option', { name: /GPT-5.5/ }));
	await fireEvent.click(screen.getByRole('button', { name: /^Default Provider default effort/ }));
	expect(document.querySelector('[data-slot="model-selector-trigger"]')?.textContent).toContain('GPT-5.5');
	await fireEvent.change(screen.getByRole('combobox', { name: 'Garcon Script restriction' }), { target: { value: 'off' } });
	await fireEvent.click(screen.getByRole('button', { name: 'Done' }));
	const defaults = onchange.mock.calls[0][0];
	expect(defaults).toMatchObject({ modelSpec: codex, scriptPermissions: 'off' });
	host.unmount();
	render(WorkflowRunDefaultsTestHost, { defaults, onchange });
	await fireEvent.click(screen.getByRole('button', { name: 'Run defaults' }));
	expect(document.querySelector('[data-slot="model-selector-trigger"]')?.textContent).toContain('GPT-5.5');
	await fireEvent.change(screen.getByRole('combobox', { name: 'Provider permissions' }), { target: { value: 'plan' } });
	await fireEvent.click(screen.getByRole('button', { name: 'Done' }));
	expect(onchange.mock.calls[1][0]).toEqual({ ...defaults, permissionMode: 'plan' });
});

it('edits multiline prefills and rejects invalid JSON until corrected', async () => {
	const onchange = vi.fn();
	render(WorkflowRunDefaultsTestHost, { program: { name: 'Review', inputs: { task: 'text', data: 'json' }, actions: [] }, onchange });
	await fireEvent.click(screen.getByRole('button', { name: 'Run defaults' }));
	await fireEvent.input(screen.getByRole('textbox', { name: /task/ }), { target: {value: 'one\ntwo'} });
	const data = screen.getByRole('textbox', { name: /data/ });
	await fireEvent.input(data, {target: {value: '{'}});
	const done = screen.getByRole('button', { name: 'Done' });
	expect(done).toHaveProperty('disabled', true);
	await fireEvent.input(data, {target: {value: '[null]'}});
	await fireEvent.click(done);
	expect(onchange).toHaveBeenCalledWith({inputDefaults: {task: 'one\ntwo', data:[null]}});
});

it('saves a declared model input independently of the saved model', async () => {
	const onchange = vi.fn();
	render(WorkflowRunDefaultsTestHost, {
		program: { name: 'Review', inputs: { reviewer: 'model', task: 'text' }, actions: [] },
		defaults: { modelSpec: claude },
		onchange,
	});
	await fireEvent.click(screen.getByRole('button', { name: 'Run defaults' }));
	await fireEvent.click(
		within(screen.getByRole('group', { name: 'reviewer' })).getByRole('button', {
			name: 'Choose a model',
		}),
	);
	await fireEvent.click(await screen.findByRole('button', { name: /^Codex\b/ }));
	await fireEvent.click(await screen.findByRole('option', { name: /GPT-5.5/ }));
	await fireEvent.click(screen.getByRole('button', { name: /^Default Provider default effort/ }));
	await fireEvent.click(screen.getByRole('button', { name: 'Done' }));
	expect(onchange).toHaveBeenCalledWith({
		modelSpec: claude,
		inputDefaults: { reviewer: codex },
	});
});
