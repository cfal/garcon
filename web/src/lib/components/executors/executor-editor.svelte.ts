import { isDefiniteMutationFailure } from '$lib/api/client.js';
import * as api from '$lib/api/executors.js';
import * as m from '$lib/paraglide/messages.js';
import type { ExecutorsStore } from '$lib/executors/executors-store.svelte.js';
import {
	isRemoteExecutorId,
	type BrowserExecutorConnection,
	type ExecutorDirection,
	type ExecutorSnapshot,
	type UpdateExecutorRequest,
} from '$shared/executors';

export class ExecutorEditor {
	id = $state<string | null>(null);
	label = $state('');
	direction = $state<ExecutorDirection>('executor-connects');
	connectionUrl = $state('');
	savedDirection = $state<ExecutorDirection | null>(null);
	savedTargetUrl = $state<string | null>(null);
	noTls = $state(false);
	allowUnverifiedTls = $state(false);
	enabled = $state(true);
	busy = $state(false);
	error = $state<string | null>(null);
	confirmDelete = $state(false);
	connectionLoadError = $state<string | null>(null);
	#connectionBaselineLoaded = $state(true);
	#version = 0;
	#savedConnection = $state.raw<BrowserExecutorConnection | null>(null);
	#originalEnabled: boolean | null = true;

	constructor(private readonly executors: ExecutorsStore, private readonly transport = api) {}

	get directionChanged(): boolean {
		return this.savedDirection !== null && this.direction !== this.savedDirection;
	}

	get acceptsConnectionUrl(): boolean {
		return this.direction === 'controller-connects';
	}

	get requiresConnectionUrl(): boolean {
		return this.acceptsConnectionUrl && (this.id === null || this.directionChanged);
	}

	get convertsToWorkerConnects(): boolean {
		return this.directionChanged && this.direction === 'executor-connects';
	}

	get showsSavedTarget(): boolean {
		return this.savedTargetUrl !== null && !this.directionChanged;
	}

	get showsWorkerOnboarding(): boolean {
		return this.id !== null && this.savedDirection === 'executor-connects' && !this.directionChanged;
	}

	get exportCommand(): string | null {
		if (!isRemoteExecutorId(this.id)) return null;
		return `garcon-cli --runtime controller executor connection ${this.id} --output /path/outside/your/projects/garcon-executor-${this.id}.url`;
	}

	get withoutTls(): boolean {
		const address = this.#pastedConnectionUrl || (this.showsSavedTarget ? this.savedTargetUrl ?? '' : '');
		try { return new URL(address).protocol === 'ws:'; }
		catch { return false; }
	}

	get canSave(): boolean {
		return !this.busy && this.#connectionBaselineLoaded && Boolean(this.label.trim())
			&& (!this.requiresConnectionUrl || Boolean(this.#pastedConnectionUrl));
	}

	get canEditConnection(): boolean {
		return !this.busy && this.#connectionBaselineLoaded;
	}

	get canRetryConnectionLoad(): boolean {
		return this.id !== null && !this.busy && !this.#connectionBaselineLoaded;
	}

	get #pastedConnectionUrl(): string {
		return this.acceptsConnectionUrl ? this.connectionUrl.trim() : '';
	}

	discardConnectionUrl(): void {
		this.connectionUrl = '';
	}

	clear(): void {
		this.#version += 1;
		this.id = null;
		this.label = '';
		this.direction = 'executor-connects';
		this.connectionUrl = '';
		this.savedDirection = null;
		this.savedTargetUrl = null;
		this.noTls = false;
		this.allowUnverifiedTls = false;
		this.enabled = true;
		this.busy = false;
		this.error = null;
		this.confirmDelete = false;
		this.connectionLoadError = null;
		this.#connectionBaselineLoaded = true;
		this.#savedConnection = null;
		this.#originalEnabled = true;
	}

	async edit(executor: ExecutorSnapshot): Promise<void> {
		this.clear();
		this.id = executor.id;
		this.label = executor.label;
		this.direction = this.savedDirection = executor.direction ?? 'executor-connects';
		this.enabled = this.#originalEnabled = executor.enabled;
		this.#connectionBaselineLoaded = false;
		await this.#loadConnection(executor.id);
	}

	async retryConnectionLoad(): Promise<void> {
		const id = this.id;
		if (!id || !this.canRetryConnectionLoad) return;
		await this.#loadConnection(id);
	}

	async #loadConnection(id: string): Promise<void> {
		const version = this.#version;
		this.busy = true;
		this.connectionLoadError = null;
		try {
			const connection = await this.transport.getExecutorConnection(id);
			if (version !== this.#version) return;
			this.#applyConnection(connection);
		} catch (error) {
			if (version === this.#version) {
				this.connectionLoadError = error instanceof Error ? error.message : 'Unable to load connection';
			}
		} finally {
			if (version === this.#version) this.busy = false;
		}
	}

	async save(): Promise<boolean> {
		if (!this.canSave) return false;
		this.busy = true;
		this.error = null;
		const version = this.#version;
		const previousExecutors = this.executors.executors;
		const allowUnverifiedTls = this.direction === 'controller-connects' && !this.withoutTls && this.allowUnverifiedTls;
		const pastedUrl = this.#pastedConnectionUrl;
		try {
			if (this.id) {
				const connectionChanged = Boolean(pastedUrl) || this.directionChanged
					|| this.noTls !== this.#savedConnection?.noTls
					|| allowUnverifiedTls !== this.#savedConnection.allowUnverifiedTls;
				let connection: UpdateExecutorRequest['connection'];
				if (connectionChanged && this.#savedConnection) {
					connection = {
						direction: this.direction,
						...(pastedUrl ? { connectionUrl: pastedUrl } : {}),
						noTls: this.noTls,
						allowUnverifiedTls,
						expectedRevision: this.#savedConnection.revision,
					};
				}
				const executors = await this.transport.updateExecutor(this.id, {
					label: this.label.trim(),
					...(this.enabled !== this.#originalEnabled ? { enabled: this.enabled } : {}),
					...(connection ? { connection } : {}),
				});
				if (this.executors.executors === previousExecutors) this.executors.applySnapshot(executors);
				else await this.executors.refreshAfterMutation();
				if (version !== this.#version) return false;
				if (connection) {
					this.connectionUrl = '';
					this.#connectionBaselineLoaded = false;
					await this.#loadConnection(this.id);
					if (version !== this.#version) return false;
				}
			} else {
				const result = await this.transport.createExecutor({
					label: this.label.trim(), noTls: this.noTls, allowUnverifiedTls,
					...(this.direction === 'executor-connects' ? { direction: 'executor-connects' } : { direction: 'controller-connects', connectionUrl: pastedUrl }),
				});
				await this.executors.refreshAfterMutation();
				if (version !== this.#version) return false;
				this.id = result.id;
				this.#applyConnection(result);
			}
			this.connectionUrl = '';
			this.#originalEnabled = this.enabled;
			return true;
		} catch (error) {
			if (!isDefiniteMutationFailure(error, { clientErrorOnly: 'coded' })) {
				await this.#reconcileUnknownSave(version);
				return false;
			}
			if (version !== this.#version) return false;
			this.error = error.message;
			if (error.errorCode === 'EXECUTOR_CONNECTION_CHANGED') {
				this.discardConnectionUrl();
				this.#connectionBaselineLoaded = false;
			}
			return false;
		} finally {
			if (version === this.#version) this.busy = false;
		}
	}

	async #reconcileUnknownSave(version: number): Promise<void> {
		if (version === this.#version) {
			this.connectionUrl = '';
			if (this.id) {
				this.#connectionBaselineLoaded = false;
				this.#originalEnabled = null;
			}
			this.error = this.id ? m.executors_save_unconfirmed() : m.executors_create_unconfirmed();
		}
		await this.executors.refreshAfterMutation().catch(() => undefined);
	}

	async remove(): Promise<boolean> {
		if (!this.id || this.busy || !this.confirmDelete) return false;
		this.busy = true;
		const version = this.#version;
		const previousExecutors = this.executors.executors;
		try {
			const executors = await this.transport.removeExecutor(this.id);
			if (this.executors.executors === previousExecutors) this.executors.applySnapshot(executors);
			else await this.executors.refreshAfterMutation();
			if (version !== this.#version) return false;
			this.clear();
			return true;
		} catch (error) {
			if (version === this.#version) this.error = error instanceof Error ? error.message : 'Unable to remove executor';
			return false;
		} finally {
			if (version === this.#version) this.busy = false;
		}
	}

	#applyConnection(connection: BrowserExecutorConnection): void {
		this.direction = this.savedDirection = connection.direction;
		this.connectionUrl = '';
		this.savedTargetUrl = connection.targetUrl ?? null;
		this.noTls = connection.noTls;
		this.allowUnverifiedTls = connection.allowUnverifiedTls;
		this.#savedConnection = connection;
		this.#connectionBaselineLoaded = true;
		this.connectionLoadError = null;
		this.error = null;
	}
}
