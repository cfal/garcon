import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { flushSync } from 'svelte';
import { afterEach, expect, it, vi } from 'vitest';
import { ExecutorsStore } from '$lib/executors/executors-store.svelte.js';
import {
	localExecutor,
	remoteExecutor,
} from '$lib/executors/__tests__/fixtures.js';
import ExecutorSelector from '../ExecutorSelector.svelte';

afterEach(cleanup);

it('selects file-capable executors and keeps unavailable executors visible but disabled', async () => {
	const remote = {
		...remoteExecutor,
		executorServices: { files: true, git: false, gh: false, terminals: false, directoryCreation: true, browser: false, scriptEvaluation: true },
	};
	const offline = {
		...remote,
		id: '33333333-3333-4333-8333-333333333333',
		label: 'Offline worker',
		availability: 'offline' as const,
	};
	const unsupported = {
		...remoteExecutor,
		id: '44444444-4444-4444-8444-444444444444',
		label: 'Unsupported worker',
	};
	const snapshot = [localExecutor, remote, offline, unsupported];
	const read = vi.fn(async () => snapshot);
	const executors = new ExecutorsStore(read);
	executors.applySnapshot(snapshot);
	const onSelect = vi.fn();
	render(ExecutorSelector, { executors, executorId: 'local', service: 'files', onSelect });
	await fireEvent.click(screen.getByRole('button', { name: 'Executor: Local' }));
	expect(read).toHaveBeenCalledOnce();
	expect(screen.getByRole('menuitemradio', { name: 'Local' }).getAttribute('aria-checked')).toBe(
		'true',
	);
	expect(
		screen.getByRole('menuitemradio', { name: /Offline worker/ }).getAttribute('aria-disabled'),
	).toBe('true');
	expect(
		screen.getByRole('menuitemradio', { name: /Unsupported worker/ }).getAttribute('aria-disabled'),
	).toBe('true');
	await fireEvent.click(screen.getByRole('menuitemradio', { name: 'Worker' }));
	expect(onSelect).toHaveBeenCalledWith(remote.id);
	await fireEvent.click(screen.getByRole('button', { name: 'Executor: Local' }));
	await fireEvent.click(screen.getByRole('menuitemradio', { name: 'Local' }));
	expect(onSelect).toHaveBeenLastCalledWith('local');
});

for (const presentation of ['toolbar', 'inline', 'field'] as const) {
	it.each(['files', 'git', 'agents'] as const)(
		`hides the %s ${presentation} selector for a Local-only inventory`,
		(service) => {
			const executors = new ExecutorsStore();
			executors.applySnapshot([localExecutor]);
			render(ExecutorSelector, { executors, executorId: 'local', service, presentation, onSelect: vi.fn() });
			expect(screen.queryByRole('button', { name: /Executor:/ })).toBeNull();
		},
	);
}

it('hides a retained missing selection when only Local remains configured', () => {
	const executors = new ExecutorsStore();
	executors.applySnapshot([localExecutor]);
	render(ExecutorSelector, { executors, executorId: remoteExecutor.id, service: 'agents', onSelect: vi.fn() });
	expect(screen.queryByRole('button', { name: /Executor:/ })).toBeNull();
});

it('hides the selector before executor discovery completes', () => {
	const executors = new ExecutorsStore();
	render(ExecutorSelector, { executors, executorId: 'local', service: 'agents', onSelect: vi.fn() });
	expect(screen.queryByRole('button', { name: /Executor:/ })).toBeNull();
});

it('retains a missing chat executor without presenting Local as the selected host', async () => {
	const executors = new ExecutorsStore(async () => [localExecutor]);
	executors.applySnapshot([localExecutor]);
	const onSelect = vi.fn();
	render(ExecutorSelector, { executors, executorId: remoteExecutor.id, service: 'agents', presentation: 'inline', onSelect });
	await fireEvent.click(screen.getByRole('button', { name: `Executor: Unavailable executor: ${remoteExecutor.id}` }));
	const missing = screen.getByRole('menuitemradio', { name: /Unavailable executor/ });
	expect(missing.getAttribute('aria-disabled')).toBe('true');
	expect(missing.getAttribute('aria-checked')).toBe('true');
	expect(screen.getByRole('menuitemradio', { name: 'Local' }).getAttribute('aria-checked')).toBe('false');
	expect(onSelect).not.toHaveBeenCalled();
});

it('labels a committed remote neutrally until discovery resolves its identity', async () => {
	const executors = new ExecutorsStore(async () => [localExecutor, remoteExecutor]);
	render(ExecutorSelector, { executors, executorId: remoteExecutor.id, presentation: 'inline', service: 'agents', onSelect: vi.fn() });
	const trigger = screen.getByRole('button', { name: 'Executor: Remote executor' });
	expect(trigger.textContent?.trim()).toBe('Remote executor');
	expect(trigger.title).toBe('Remote executor');
	await fireEvent.click(trigger);
	await waitFor(() => expect(trigger.title).toBe('Worker'));
});

it.each(['files', 'git', 'agents'] as const)(
	'shows the themed executor icon with an offline remote (%s)',
	(service) => {
		const executors = new ExecutorsStore();
		executors.applySnapshot([localExecutor, { ...remoteExecutor, availability: 'offline' }]);
		render(ExecutorSelector, { executors, executorId: 'local', service, onSelect: vi.fn() });
		const trigger = screen.getByRole('button', { name: 'Executor: Local' });
		expect(trigger.querySelector('svg.lucide-network.text-file-icon-folder')).not.toBeNull();
	},
);

it('selects Git-capable executors independently of Files capability', async () => {
	const remote = {
		...remoteExecutor,
		executorServices: { files: false, git: true, gh: false, terminals: false, directoryCreation: false, browser: false, scriptEvaluation: false },
	};
	const snapshot = [localExecutor, remote];
	const executors = new ExecutorsStore(async () => snapshot);
	executors.applySnapshot(snapshot);
	const onSelect = vi.fn();
	render(ExecutorSelector, { executors, executorId: 'local', service: 'git', onSelect });
	await fireEvent.click(screen.getByRole('button', { name: 'Executor: Local' }));
	await fireEvent.click(screen.getByRole('menuitemradio', { name: 'Worker' }));
	expect(onSelect).toHaveBeenCalledWith(remote.id);
});

it('selects execution hosts without requiring Files or Git and retains missing selections', async () => {
	const snapshot = [localExecutor, remoteExecutor];
	const executors = new ExecutorsStore(async () => snapshot);
	executors.applySnapshot(snapshot);
	const onSelect = vi.fn();
	render(ExecutorSelector, { executors, executorId: 'missing', service: 'agents', presentation: 'inline', onSelect });
	const trigger = screen.getByRole('button', { name: /Executor:/ });
	expect(trigger.classList.contains('composer-executor-trigger')).toBe(true);
	await fireEvent.click(trigger);
	expect(screen.getByRole('menuitemradio', { name: /Unavailable/ }).getAttribute('aria-disabled')).toBe('true');
	await fireEvent.click(screen.getByRole('menuitemradio', { name: 'Worker' }));
	expect(onSelect).toHaveBeenCalledWith(remoteExecutor.id);
});

it('updates the selected label and open menu availability when inventory changes', async () => {
	const remote = {
		...remoteExecutor,
		executorServices: { ...remoteExecutor.executorServices, git: true },
	};
	const snapshot = [localExecutor, remote];
	const executors = new ExecutorsStore(async () => snapshot);
	executors.applySnapshot(snapshot);
	render(ExecutorSelector, {
		executors,
		executorId: remote.id,
		service: 'git',
		onSelect: vi.fn(),
	});
	const picker = screen.getByRole('button', { name: 'Executor: Worker' });
	await fireEvent.click(picker);
	const renamed = { ...remote, label: 'Renamed worker' };
	executors.applySnapshot([localExecutor, { ...renamed, availability: 'offline' }]);
	await waitFor(() => {
		expect(picker.getAttribute('aria-label')).toBe('Executor: Renamed worker');
		expect(picker.getAttribute('title')).toBe('Renamed worker');
		expect(picker.textContent?.trim()).toBe('Renamed worker');
		expect(
			screen.getByRole('menuitemradio', { name: /Renamed worker/ }).getAttribute('aria-disabled'),
		).toBe('true');
	});
	executors.applySnapshot([localExecutor, renamed]);
	await waitFor(() =>
		expect(
			screen.getByRole('menuitemradio', { name: 'Renamed worker' }).getAttribute('aria-disabled'),
		).not.toBe('true'),
	);
});

it('updates visibility when remote executors are removed and added', () => {
	const executors = new ExecutorsStore();
	executors.applySnapshot([localExecutor, remoteExecutor]);
	render(ExecutorSelector, { executors, executorId: 'local', service: 'agents', onSelect: vi.fn() });
	expect(screen.getByRole('button', { name: 'Executor: Local' })).toBeTruthy();
	executors.applySnapshot([localExecutor]);
	flushSync();
	expect(screen.queryByRole('button', { name: /Executor:/ })).toBeNull();
	executors.applySnapshot([localExecutor, remoteExecutor]);
	flushSync();
	expect(screen.getByRole('button', { name: 'Executor: Local' })).toBeTruthy();
});
