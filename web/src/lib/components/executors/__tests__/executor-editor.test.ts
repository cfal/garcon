import { describe, expect, it, vi } from 'vitest';
import { ApiError } from '$lib/api/client';
import * as m from '$lib/paraglide/messages.js';
import type * as api from '$lib/api/executors';
import { ExecutorsStore } from '$lib/executors/executors-store.svelte';
import { localExecutor, remoteExecutor } from '$lib/executors/__tests__/fixtures';
import type { BrowserExecutorConnection, ExecutorSnapshot } from '$shared/executors';
import { ExecutorEditor } from '../executor-editor.svelte.ts';

const canarySecret = 'SyntheticCanarySecretValueForEditorTests0000';
const dialingConnection = {
	revision: 'dialing-revision',
	direction: 'executor-connects',
	noTls: false,
	allowUnverifiedTls: false,
} satisfies BrowserExecutorConnection;
const listeningConnection = {
	revision: 'listening-revision',
	direction: 'controller-connects',
	targetUrl: 'wss://worker.test/executor',
	noTls: false,
	allowUnverifiedTls: false,
} satisfies BrowserExecutorConnection;
const outboundExecutor = { ...remoteExecutor, direction: 'controller-connects' } satisfies ExecutorSnapshot;

function fixture(connection: BrowserExecutorConnection = dialingConnection) {
	const read = vi.fn<typeof api.getExecutors>(async () => [localExecutor, remoteExecutor]);
	const executors = new ExecutorsStore(read);
	executors.applySnapshot([localExecutor, remoteExecutor]);
	const transport = {
		getExecutors: read,
		createExecutor: vi.fn<typeof api.createExecutor>(async () => ({ id: remoteExecutor.id, ...dialingConnection })),
		getExecutorConnection: vi.fn<typeof api.getExecutorConnection>(async () => connection),
		updateExecutor: vi.fn<typeof api.updateExecutor>(async () => [localExecutor, remoteExecutor]),
		removeExecutor: vi.fn<typeof api.removeExecutor>(async () => [localExecutor]),
	} satisfies typeof api;
	return { executors, read, transport, editor: new ExecutorEditor(executors, transport) };
}

describe('ExecutorEditor', () => {
	it('never includes existing CLI grants in a connection editor save', async () => {
		const { editor, transport } = fixture();
		await editor.edit({ ...remoteExecutor, allowControllerCli: true, allowExecutorManagement: true });
		await editor.save();
		expect(transport.updateExecutor).toHaveBeenLastCalledWith(remoteExecutor.id, { label: remoteExecutor.label });
	});

	it('refreshes creation after a held pre-create snapshot without WebSocket delivery', async () => {
		const { editor, executors, read } = fixture();
		const response = Promise.withResolvers<readonly ExecutorSnapshot[]>();
		read.mockReturnValueOnce(response.promise);
		const discovery = executors.refresh();
		editor.label = 'New worker';
		const saving = editor.save();
		response.resolve([localExecutor]);
		await discovery;
		expect(await saving).toBe(true);
		expect(read).toHaveBeenCalledTimes(2);
		expect(executors.get(remoteExecutor.id)).toEqual(remoteExecutor);
	});

	it('creates a dialing executor and offers only the private export command', async () => {
		const { editor, transport } = fixture();
		editor.label = ' Build Executor ';
		expect(editor.exportCommand).toBeNull();
		expect(await editor.save()).toBe(true);
		expect(transport.createExecutor).toHaveBeenCalledWith({
			label: 'Build Executor', direction: 'executor-connects', noTls: false, allowUnverifiedTls: false,
		});
		expect(editor.id).toBe(remoteExecutor.id);
		expect(editor.connectionUrl).toBe('');
		expect(editor.savedTargetUrl).toBeNull();
		expect(editor.acceptsConnectionUrl).toBe(false);
		expect(editor.showsWorkerOnboarding).toBe(true);
		expect(editor.exportCommand).toBe(
			`garcon-cli --runtime controller executor connection ${remoteExecutor.id} --output /path/outside/your/projects/garcon-executor-${remoteExecutor.id}.url`,
		);
		expect(transport.getExecutorConnection).not.toHaveBeenCalled();
		editor.clear();
		expect(editor.showsWorkerOnboarding).toBe(false);
	});

	it('passes a pasted listener URL through the outbound creation contract and then forgets it', async () => {
		const { editor, transport } = fixture();
		transport.createExecutor.mockResolvedValueOnce({ id: remoteExecutor.id, ...listeningConnection, targetUrl: 'ws://worker.test:1234/executor', noTls: true });
		editor.label = 'Worker';
		editor.direction = 'controller-connects';
		expect(editor.canSave).toBe(false);
		editor.connectionUrl = `ws://worker.test:1234/executor#secret=${canarySecret}`;
		editor.noTls = true;
		expect(editor.canSave).toBe(true);
		await editor.save();
		expect(transport.createExecutor).toHaveBeenCalledWith({
			label: 'Worker', direction: 'controller-connects', noTls: true, allowUnverifiedTls: false,
			connectionUrl: `ws://worker.test:1234/executor#secret=${canarySecret}`,
		});
		expect(editor.connectionUrl).toBe('');
		expect(editor.savedTargetUrl).toBe('ws://worker.test:1234/executor');
		expect(editor.showsWorkerOnboarding).toBe(false);
	});

	it('loads only non-secret connection metadata for editing', async () => {
		const { editor, transport } = fixture(listeningConnection);
		await editor.edit(outboundExecutor);
		expect(transport.getExecutorConnection).toHaveBeenCalledWith(remoteExecutor.id);
		expect(editor.direction).toBe('controller-connects');
		expect(editor.savedTargetUrl).toBe(listeningConnection.targetUrl);
		expect(editor.connectionUrl).toBe('');
		expect(editor.showsSavedTarget).toBe(true);
		expect(editor.requiresConnectionUrl).toBe(false);
		expect(editor.canSave).toBe(true);
	});

	it('omits a connection edit for a rename and sends only an explicitly pasted replacement URL', async () => {
		const { editor, transport } = fixture(listeningConnection);
		await editor.edit(outboundExecutor);
		editor.label = 'Renamed';
		await editor.save();
		expect(transport.updateExecutor).toHaveBeenCalledWith(remoteExecutor.id, { label: 'Renamed' });
		editor.connectionUrl = `wss://replacement.test/executor#secret=${canarySecret}`;
		transport.getExecutorConnection.mockResolvedValue({ ...listeningConnection, targetUrl: 'wss://replacement.test/executor' });
		await editor.save();
		expect(transport.updateExecutor).toHaveBeenLastCalledWith(remoteExecutor.id, {
			label: 'Renamed',
			connection: {
				direction: 'controller-connects',
				connectionUrl: `wss://replacement.test/executor#secret=${canarySecret}`,
				noTls: false,
				allowUnverifiedTls: false,
				expectedRevision: listeningConnection.revision,
			},
		});
		expect(editor.connectionUrl).toBe('');
		expect(editor.savedTargetUrl).toBe('wss://replacement.test/executor');
		editor.enabled = false;
		await editor.save();
		expect(transport.updateExecutor).toHaveBeenLastCalledWith(remoteExecutor.id, { label: 'Renamed', enabled: false });
	});

	it('omits the address from policy-only edits so the stored credential is kept', async () => {
		const { editor, transport } = fixture();
		await editor.edit(remoteExecutor);
		editor.noTls = true;
		expect(await editor.save()).toBe(true);
		expect(transport.updateExecutor).toHaveBeenLastCalledWith(remoteExecutor.id, {
			label: remoteExecutor.label,
			connection: { direction: 'executor-connects', noTls: true, allowUnverifiedTls: false, expectedRevision: dialingConnection.revision },
		});
	});

	it('refuses to apply an edit over a connection changed elsewhere until the current one is loaded', async () => {
		const { editor, transport } = fixture();
		await editor.edit(remoteExecutor);
		editor.label = 'Renamed';
		editor.noTls = true;
		transport.updateExecutor.mockRejectedValueOnce(
			new ApiError(409, 'The executor connection changed', 'EXECUTOR_CONNECTION_CHANGED'),
		);
		expect(await editor.save()).toBe(false);
		expect(editor.error).toBe('The executor connection changed');
		expect(editor.canSave).toBe(false);
		expect(editor.canRetryConnectionLoad).toBe(true);
		transport.getExecutorConnection.mockResolvedValue(listeningConnection);
		await editor.retryConnectionLoad();
		expect(editor.error).toBeNull();
		expect(editor.label).toBe('Renamed');
		expect(editor.direction).toBe('controller-connects');
		expect(editor.savedTargetUrl).toBe(listeningConnection.targetUrl);
		expect(editor.noTls).toBe(false);
		expect(await editor.save()).toBe(true);
		expect(transport.updateExecutor).toHaveBeenLastCalledWith(remoteExecutor.id, { label: 'Renamed' });
	});

	it('drops a pasted address once the connection it was entered for has changed', async () => {
		const { editor, transport } = fixture(listeningConnection);
		await editor.edit(outboundExecutor);
		editor.connectionUrl = `wss://worker.test/executor#secret=${canarySecret}`;
		transport.updateExecutor.mockRejectedValueOnce(
			new ApiError(409, 'The executor connection changed', 'EXECUTOR_CONNECTION_CHANGED'),
		);
		transport.getExecutorConnection.mockRejectedValueOnce(new TypeError('Failed to fetch'));
		expect(await editor.save()).toBe(false);
		expect(editor.connectionUrl).toBe('');
		await editor.retryConnectionLoad();
		expect(editor.connectionUrl).toBe('');
		expect(editor.canSave).toBe(false);
	});

	it('compares the first edit after creation with the connection the controller returned', async () => {
		const { editor, transport } = fixture();
		editor.label = 'Worker';
		await editor.save();
		editor.noTls = true;
		await editor.save();
		expect(transport.updateExecutor.mock.lastCall?.[1].connection?.expectedRevision).toBe(dialingConnection.revision);
	});

	it.each([
		['a lost response', new TypeError('Failed to fetch')],
		['an unknown write outcome', new ApiError(503, 'Durability unknown', 'EXECUTOR_UNAVAILABLE')],
	])('requires the current connection again after %s and never resends the pasted credential', async (_case, failure) => {
		const { editor, transport, read } = fixture(listeningConnection);
		await editor.edit(outboundExecutor);
		editor.connectionUrl = `wss://worker.test/executor#secret=${canarySecret}`;
		transport.updateExecutor.mockRejectedValueOnce(failure);
		expect(await editor.save()).toBe(false);
		expect(editor.connectionUrl).toBe('');
		expect(editor.error).toBe(m.executors_save_unconfirmed());
		expect(editor.canSave).toBe(false);
		expect(read).toHaveBeenCalledOnce();
		transport.getExecutorConnection.mockResolvedValue({ ...listeningConnection, revision: 'replaced-revision' });
		await editor.retryConnectionLoad();
		editor.label = 'Renamed';
		expect(await editor.save()).toBe(true);
		expect(transport.updateExecutor).toHaveBeenLastCalledWith(remoteExecutor.id, { label: 'Renamed', enabled: true });
	});

	it('states the enabled setting again after an unconfirmed change to it', async () => {
		const { editor, transport } = fixture();
		await editor.edit({ ...remoteExecutor, enabled: false });
		editor.enabled = true;
		transport.updateExecutor.mockRejectedValueOnce(new TypeError('Failed to fetch'));
		expect(await editor.save()).toBe(false);
		await editor.retryConnectionLoad();
		editor.enabled = false;
		expect(await editor.save()).toBe(true);
		expect(transport.updateExecutor).toHaveBeenLastCalledWith(remoteExecutor.id, { label: remoteExecutor.label, enabled: false });
		expect(await editor.save()).toBe(true);
		expect(transport.updateExecutor).toHaveBeenLastCalledWith(remoteExecutor.id, { label: remoteExecutor.label });
	});

	it('discards the pasted credential and refreshes the list when creation is not confirmed', async () => {
		const { editor, transport, read } = fixture();
		editor.label = 'Worker';
		editor.direction = 'controller-connects';
		editor.connectionUrl = `wss://worker.test/executor#secret=${canarySecret}`;
		transport.createExecutor.mockRejectedValueOnce(new TypeError('Failed to fetch'));
		expect(await editor.save()).toBe(false);
		expect(editor.id).toBeNull();
		expect(editor.connectionUrl).toBe('');
		expect(editor.error).toBe(m.executors_create_unconfirmed());
		expect(editor.canSave).toBe(false);
		expect(read).toHaveBeenCalledOnce();
	});

	it('keeps a pasted credential after a definite refusal', async () => {
		const { editor, transport } = fixture(listeningConnection);
		await editor.edit(outboundExecutor);
		const pasted = `wss://worker.test/executor#secret=${canarySecret}`;
		editor.connectionUrl = pasted;
		transport.updateExecutor.mockRejectedValueOnce(new ApiError(409, 'Executor is in use', 'EXECUTOR_IN_USE'));
		expect(await editor.save()).toBe(false);
		expect(editor.connectionUrl).toBe(pasted);
		expect(editor.error).toBe('Executor is in use');
		expect(editor.canSave).toBe(true);
	});

	it('converts a listener into a dialing worker without a listener address and then offers the export', async () => {
		const { editor, transport } = fixture(listeningConnection);
		await editor.edit(outboundExecutor);
		editor.direction = 'executor-connects';
		expect(editor.convertsToWorkerConnects).toBe(true);
		expect(editor.acceptsConnectionUrl).toBe(false);
		expect(editor.requiresConnectionUrl).toBe(false);
		expect(editor.showsSavedTarget).toBe(false);
		expect(editor.showsWorkerOnboarding).toBe(false);
		editor.connectionUrl = `ws://listener.test:9000/executor#secret=${canarySecret}`;
		transport.getExecutorConnection.mockResolvedValue(dialingConnection);
		expect(await editor.save()).toBe(true);
		expect(transport.updateExecutor).toHaveBeenLastCalledWith(remoteExecutor.id, {
			label: remoteExecutor.label,
			connection: { direction: 'executor-connects', noTls: false, allowUnverifiedTls: false, expectedRevision: listeningConnection.revision },
		});
		expect(editor.savedDirection).toBe('executor-connects');
		expect(editor.savedTargetUrl).toBeNull();
		expect(editor.convertsToWorkerConnects).toBe(false);
		expect(editor.showsWorkerOnboarding).toBe(true);
	});

	it('requires the listener connection URL before converting a dialing worker into a listener', async () => {
		const { editor, transport } = fixture();
		await editor.edit(remoteExecutor);
		editor.direction = 'controller-connects';
		expect(editor.requiresConnectionUrl).toBe(true);
		expect(await editor.save()).toBe(false);
		expect(transport.updateExecutor).not.toHaveBeenCalled();
		editor.connectionUrl = `wss://listener.test/executor#secret=${canarySecret}`;
		transport.getExecutorConnection.mockResolvedValue({ ...listeningConnection, targetUrl: 'wss://listener.test/executor' });
		expect(await editor.save()).toBe(true);
		expect(transport.updateExecutor).toHaveBeenLastCalledWith(remoteExecutor.id, {
			label: remoteExecutor.label,
			connection: {
				direction: 'controller-connects',
				connectionUrl: `wss://listener.test/executor#secret=${canarySecret}`,
				noTls: false,
				allowUnverifiedTls: false,
				expectedRevision: dialingConnection.revision,
			},
		});
		expect(editor.savedTargetUrl).toBe('wss://listener.test/executor');
	});

	it('persists certificate opt-out only for outbound connections and clears it with the editor', async () => {
		const { editor, transport } = fixture(listeningConnection);
		await editor.edit(outboundExecutor);
		expect(editor.allowUnverifiedTls).toBe(false);
		editor.allowUnverifiedTls = true;
		transport.getExecutorConnection.mockResolvedValue({ ...listeningConnection, allowUnverifiedTls: true });
		await editor.save();
		expect(transport.updateExecutor).toHaveBeenLastCalledWith(remoteExecutor.id, {
			label: remoteExecutor.label,
			connection: { direction: 'controller-connects', noTls: false, allowUnverifiedTls: true, expectedRevision: listeningConnection.revision },
		});
		editor.direction = 'executor-connects';
		await editor.save();
		expect(transport.updateExecutor.mock.lastCall?.[1].connection?.allowUnverifiedTls).toBe(false);
		editor.clear();
		expect(editor.allowUnverifiedTls).toBe(false);
	});

	it('derives the TLS warning from the saved address without a secret', async () => {
		const { editor } = fixture({ ...listeningConnection, targetUrl: 'ws://worker.test:1234/executor', noTls: true });
		await editor.edit(outboundExecutor);
		expect(editor.withoutTls).toBe(true);
		editor.connectionUrl = `wss://worker.test/executor#secret=${canarySecret}`;
		expect(editor.withoutTls).toBe(false);
	});

	it('produces an export command without shell metacharacters or a destination in the current directory', async () => {
		const { editor } = fixture();
		await editor.edit(remoteExecutor);
		const command = editor.exportCommand;
		expect(command).not.toBeNull();
		expect(command).not.toMatch(/[<>|;&$`'"\\(){}*?!#~\n]/u);
		expect(command?.split(' ')).toEqual([
			'garcon-cli', '--runtime', 'controller', 'executor', 'connection', remoteExecutor.id,
			'--output', `/path/outside/your/projects/garcon-executor-${remoteExecutor.id}.url`,
		]);
		await editor.edit({ ...remoteExecutor, id: 'worker;$(touch synthetic)' });
		expect(editor.exportCommand).toBeNull();
	});

	it('blocks saving until connection metadata loads and never reuses a previous baseline', async () => {
		const { editor, transport } = fixture(listeningConnection);
		await editor.edit(outboundExecutor);
		editor.allowUnverifiedTls = true;
		expect(await editor.save()).toBe(true);
		expect(editor.canSave).toBe(true);
		editor.clear();

		const secondExecutor = { ...remoteExecutor, id: '33333333-3333-4333-8333-333333333333', label: 'Second worker' } satisfies ExecutorSnapshot;
		transport.getExecutorConnection.mockRejectedValueOnce(new Error('Synthetic metadata failure'));
		transport.updateExecutor.mockClear();
		await editor.edit(secondExecutor);
		expect(editor.connectionLoadError).toBe('Synthetic metadata failure');
		expect(editor.error).toBeNull();
		editor.label = 'Renamed second worker';
		expect(editor.canSave).toBe(false);
		expect(editor.canEditConnection).toBe(false);
		editor.connectionUrl = 'wss://worker.test/#secret=synthetic';
		expect(editor.canRetryConnectionLoad).toBe(true);
		expect(await editor.save()).toBe(false);
		expect(transport.updateExecutor).not.toHaveBeenCalled();

		transport.getExecutorConnection.mockResolvedValueOnce(dialingConnection);
		await editor.retryConnectionLoad();
		expect(transport.getExecutorConnection).toHaveBeenLastCalledWith(secondExecutor.id);
		expect(editor.connectionLoadError).toBeNull();
		expect(editor.canRetryConnectionLoad).toBe(false);
		expect(editor.canEditConnection).toBe(true);
		expect(editor.connectionUrl).toBe('');
		expect(editor.canSave).toBe(true);
		expect(await editor.save()).toBe(true);
		expect(transport.updateExecutor).toHaveBeenCalledOnce();
		expect(transport.updateExecutor).toHaveBeenLastCalledWith(secondExecutor.id, { label: 'Renamed second worker' });
	});

	it('does not apply a connection after the editor closes during load', async () => {
		const { editor, transport } = fixture();
		const response = Promise.withResolvers<BrowserExecutorConnection>();
		transport.getExecutorConnection.mockReturnValue(response.promise);
		const pending = editor.edit(outboundExecutor);
		editor.clear();
		response.resolve(listeningConnection);
		await pending;
		expect(editor.id).toBeNull();
		expect(editor.savedTargetUrl).toBeNull();
		expect(editor.busy).toBe(false);
	});

	it('does not replace newer pushed readiness with an old save response', async () => {
		const { editor, transport, executors, read } = fixture();
		await editor.edit(remoteExecutor);
		const response = Promise.withResolvers<readonly ExecutorSnapshot[]>();
		transport.updateExecutor.mockReturnValue(response.promise);
		const pending = editor.save();
		executors.applySnapshot([localExecutor, remoteExecutor]);
		response.resolve([localExecutor, { ...remoteExecutor, availability: 'offline' }]);
		await pending;
		expect(read).toHaveBeenCalledTimes(1);
		expect(executors.isReady(remoteExecutor.id)).toBe(true);
	});

	it('requires delete confirmation and preserves errors without claiming deletion', async () => {
		const { editor, transport, executors } = fixture();
		await editor.edit(remoteExecutor);
		expect(await editor.remove()).toBe(false);
		expect(transport.removeExecutor).not.toHaveBeenCalled();
		editor.confirmDelete = true;
		transport.removeExecutor.mockRejectedValueOnce(new Error('Executor is in use'));
		expect(await editor.remove()).toBe(false);
		expect(editor.error).toBe('Executor is in use');
		expect(executors.get(remoteExecutor.id)).toBeDefined();
		expect(await editor.remove()).toBe(true);
		expect(executors.get(remoteExecutor.id)).toBeUndefined();
		expect(editor.id).toBeNull();
	});
});
