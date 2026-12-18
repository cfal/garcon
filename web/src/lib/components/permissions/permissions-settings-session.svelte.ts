import type {
	CliDefaults,
	ScriptDefaults,
	ScriptPermissionProfile,
	ScriptPermissionProfileChange,
	ScriptProfileRules,
	SetWorkspaceScriptPermissionsRequest,
	WorkspaceScriptPolicySnapshot,
} from '$shared/script-permissions';
import type {
	AgentCommandSettingKey,
	AgentCommandsFeatureSettings,
	RemoteSettingsSnapshot,
	UpdateRemoteSettingsInput,
} from '$shared/settings';
import { ApiError, isDefiniteMutationFailure } from '$lib/api/client.js';
import {
	getWorkspaceScriptPolicy,
	setScriptPermissionProfile,
	setWorkspaceScriptPermissions,
} from '$lib/api/script-permissions';
import { getAuthToken, onAuthRejection } from '$lib/auth/session';

export type PermissionsSettingsOperation =
	| 'load'
	| 'feature'
	| 'scripts-enabled'
	| 'local-reads'
	| 'workspace-defaults'
	| 'profile'
	| 'cli-defaults';

export type PermissionsSettingsErrorKind =
	'load-failed' | 'save-failed' | 'auth-invalidated' | 'disposed';

export interface PermissionsSettingsError {
	readonly kind: PermissionsSettingsErrorKind;
	readonly operation: PermissionsSettingsOperation;
	readonly status: number | null;
	readonly code: string | null;
}

export type PermissionsSettingsConflictKind =
	'policy-changed' | 'feature-changed' | 'refresh-failed' | 'outcome-unknown';

export interface PermissionsSettingsConflict {
	readonly kind: PermissionsSettingsConflictKind;
	readonly operation: PermissionsSettingsOperation;
}

export class PermissionsSettingsOperationError extends Error {
	readonly error: PermissionsSettingsError | null;
	readonly conflict: PermissionsSettingsConflict | null;

	constructor(
		error: PermissionsSettingsError | null,
		conflict: PermissionsSettingsConflict | null,
	) {
		super(conflict?.kind ?? error?.kind ?? 'permissions-settings-failed');
		this.name = 'PermissionsSettingsOperationError';
		this.error = error;
		this.conflict = conflict;
	}
}

export type PermissionsSettingsFeaturePatch = Partial<Record<AgentCommandSettingKey, boolean>>;

export interface PermissionsSettingsRemoteSettings {
	readonly snapshot: RemoteSettingsSnapshot | null;
	update(patch: UpdateRemoteSettingsInput): Promise<RemoteSettingsSnapshot>;
	refreshLatest(): Promise<RemoteSettingsSnapshot>;
}

export interface PermissionsSettingsSessionOptions {
	readonly settings: PermissionsSettingsRemoteSettings;
}

interface PendingBase {
	readonly operation: PermissionsSettingsOperation;
	readonly token: string | null;
	settled: boolean;
	resolve(): void;
	reject(failure: PermissionsSettingsOperationError): void;
}

interface FeatureMutation extends PendingBase {
	readonly kind: 'feature';
	readonly patch: PermissionsSettingsFeaturePatch;
	readonly base: AgentCommandsFeatureSettings;
}

interface ScriptsEnabledMutation extends PendingBase {
	readonly kind: 'scripts-enabled';
	readonly enabled: boolean;
	readonly base: WorkspaceScriptPolicySnapshot;
}

interface LocalReadsMutation extends PendingBase {
	readonly kind: 'local-reads';
	readonly allowWorkspaceReads: boolean;
	readonly base: WorkspaceScriptPolicySnapshot;
}

interface WorkspaceDefaultsMutation extends PendingBase {
	readonly kind: 'workspace-defaults';
	readonly scriptDefaults: ScriptProfileRules;
	readonly base: WorkspaceScriptPolicySnapshot;
}

interface ProfileMutation extends PendingBase {
	readonly kind: 'profile';
	readonly change: ScriptPermissionProfileChange;
	readonly base: WorkspaceScriptPolicySnapshot;
}

interface CliDefaultsMutation extends PendingBase {
	readonly kind: 'cli-defaults';
	readonly cliDefaults: CliDefaults;
	readonly base: WorkspaceScriptPolicySnapshot;
}

type Mutation =
	| FeatureMutation
	| ScriptsEnabledMutation
	| LocalReadsMutation
	| WorkspaceDefaultsMutation
	| ProfileMutation
	| CliDefaultsMutation;

type MutationInput =
	| Omit<FeatureMutation, 'token' | 'settled' | 'resolve' | 'reject'>
	| Omit<ScriptsEnabledMutation, 'token' | 'settled' | 'resolve' | 'reject'>
	| Omit<LocalReadsMutation, 'token' | 'settled' | 'resolve' | 'reject'>
	| Omit<WorkspaceDefaultsMutation, 'token' | 'settled' | 'resolve' | 'reject'>
	| Omit<ProfileMutation, 'token' | 'settled' | 'resolve' | 'reject'>
	| Omit<CliDefaultsMutation, 'token' | 'settled' | 'resolve' | 'reject'>;

const AUTH_ERROR_CODES = new Set(['AUTH_SESSION_INVALID', 'AUTH_STORAGE_UNAVAILABLE']);

function isAuthFailure(error: unknown): boolean {
	return (
		error instanceof ApiError &&
		error.errorCode !== undefined &&
		AUTH_ERROR_CODES.has(error.errorCode)
	);
}

function isPolicyConflict(error: unknown): boolean {
	return (
		error instanceof ApiError &&
		(error.status === 409 || error.errorCode === 'SCRIPT_POLICY_CHANGED')
	);
}

function statusOf(error: unknown): number | null {
	return error instanceof ApiError ? error.status : null;
}

function codeOf(error: unknown): string | null {
	return error instanceof ApiError ? (error.errorCode ?? null) : null;
}

function sameDefaults(left: ScriptDefaults, right: ScriptDefaults): boolean {
	const leftKeys = Object.keys(left) as (keyof ScriptDefaults)[];
	const rightKeys = Object.keys(right) as (keyof ScriptDefaults)[];
	if (leftKeys.length !== rightKeys.length) return false;
	return leftKeys.every((key) => Object.hasOwn(right, key) && left[key] === right[key]);
}

function sameCliDefaults(left: CliDefaults, right: CliDefaults): boolean {
	if (left.scope !== right.scope) return false;
	const leftKeys = Object.keys(left.rules) as (keyof typeof left.rules)[];
	const rightKeys = Object.keys(right.rules) as (keyof typeof right.rules)[];
	if (leftKeys.length !== rightKeys.length) return false;
	return leftKeys.every(
		(key) => Object.hasOwn(right.rules, key) && left.rules[key] === right.rules[key],
	);
}

function sameProfile(left: ScriptPermissionProfile, right: ScriptPermissionProfile): boolean {
	if (left.id !== right.id || left.name !== right.name) return false;
	const keys = Object.keys(left.rules) as (keyof typeof left.rules)[];
	return (
		keys.length === Object.keys(right.rules).length &&
		keys.every((key) => left.rules[key] === right.rules[key])
	);
}

function profileNameKey(name: string): string {
	return name.trim().toLowerCase();
}

function cloneCliDefaults(defaults: CliDefaults): CliDefaults {
	return { scope: defaults.scope, rules: { ...defaults.rules } };
}

export class PermissionsSettingsSession {
	readonly #settings: PermissionsSettingsRemoteSettings;
	#snapshot = $state.raw<WorkspaceScriptPolicySnapshot | null>(null);
	#loading = $state(false);
	#saving = $state(false);
	#error = $state.raw<PermissionsSettingsError | null>(null);
	#conflict = $state.raw<PermissionsSettingsConflict | null>(null);
	#initialized = false;
	#disposed = false;
	#unsubscribeAuth: (() => void) | null = null;
	#authToken: string | null = null;
	#generation = 0;
	#snapshotEpoch = 0;
	#readController: AbortController | null = null;
	#active: Mutation | null = null;
	#activeController: AbortController | null = null;
	#queue: Mutation[] = [];
	#pumping = false;
	#idleWaiters: (() => void)[] = [];

	constructor(options: PermissionsSettingsSessionOptions) {
		this.#settings = options.settings;
		this.#authToken = getAuthToken();
	}

	get snapshot(): WorkspaceScriptPolicySnapshot | null {
		return this.#snapshot;
	}

	get loading(): boolean {
		return this.#loading;
	}

	get saving(): boolean {
		return this.#saving;
	}

	get error(): PermissionsSettingsError | null {
		return this.#error;
	}

	get conflict(): PermissionsSettingsConflict | null {
		return this.#conflict;
	}

	initialize(): () => void {
		if (this.#disposed) return () => {};
		if (!this.#initialized) {
			this.#initialized = true;
			this.#authToken = getAuthToken();
			this.#unsubscribeAuth = onAuthRejection(({ token, code }) => {
				if (token === this.#authToken || token === getAuthToken()) this.#invalidateAuth(code);
			});
			void this.refresh();
		}
		return () => this.dispose();
	}

	dispose(): void {
		if (this.#disposed) return;
		this.#disposed = true;
		this.#unsubscribeAuth?.();
		this.#unsubscribeAuth = null;
		this.#generation += 1;
		this.#readController?.abort();
		this.#readController = null;
		this.#loading = false;
		const pending: Mutation[] = [];
		if (this.#active) pending.push(this.#active);
		pending.push(...this.#queue);
		this.#active = null;
		this.#activeController?.abort();
		this.#activeController = null;
		this.#queue = [];
		this.#saving = false;
		for (const entry of pending) {
			this.#settle(
				entry,
				this.#operationError(
					{ kind: 'disposed', operation: entry.operation, status: null, code: null },
					null,
				),
			);
		}
		this.#snapshot = null;
		this.#error = null;
		this.#conflict = null;
		this.#resolveIdle();
	}

	async refresh(): Promise<void> {
		if (this.#disposed) return;
		if (this.#active || this.#queue.length > 0 || this.#pumping) {
			await this.#waitIdle();
			if (this.#disposed) return;
		}
		const request = new AbortController();
		this.#readController?.abort();
		this.#readController = request;
		const generation = this.#generation;
		const token = getAuthToken();
		const epoch = this.#snapshotEpoch;
		const refreshSettings = this.#conflict !== null;
		this.#loading = true;
		this.#error = null;
		try {
			if (refreshSettings) {
				await this.#settings.refreshLatest();
				if (!this.#readIsCurrent(request, generation, token, epoch)) return;
			}
			const snapshot = await getWorkspaceScriptPolicy(request.signal);
			if (!this.#readIsCurrent(request, generation, token, epoch)) return;
			this.#authToken = token;
			this.#publishSnapshot(snapshot);
			this.#conflict = null;
			this.#error = null;
		} catch (error) {
			if (!this.#readIsCurrent(request, generation, token, epoch)) return;
			if (this.#handleAuthError(error, token)) return;
			this.#error = {
				kind: 'load-failed',
				operation: 'load',
				status: statusOf(error),
				code: codeOf(error),
			};
		} finally {
			if (this.#readController === request) {
				this.#readController = null;
				this.#loading = false;
			}
		}
	}

	saveFeature(
		patch: PermissionsSettingsFeaturePatch,
		base: AgentCommandsFeatureSettings,
	): Promise<void> {
		const cleanPatch: PermissionsSettingsFeaturePatch = {};
		for (const [key, value] of Object.entries(patch) as [
			AgentCommandSettingKey,
			boolean | undefined,
		][]) {
			if (typeof value === 'boolean') cleanPatch[key] = value;
		}
		if (Object.keys(cleanPatch).length === 0) return Promise.resolve();
		return this.#enqueue({ kind: 'feature', operation: 'feature', patch: cleanPatch, base });
	}

	setScriptEnabled(enabled: boolean, base: WorkspaceScriptPolicySnapshot): Promise<void> {
		return this.#enqueue({ kind: 'scripts-enabled', operation: 'scripts-enabled', enabled, base });
	}

	setLocalReads(allowWorkspaceReads: boolean, base: WorkspaceScriptPolicySnapshot): Promise<void> {
		return this.#enqueue({
			kind: 'local-reads',
			operation: 'local-reads',
			allowWorkspaceReads,
			base,
		});
	}

	applyWorkspaceDefaults(
		scriptDefaults: ScriptProfileRules,
		base: WorkspaceScriptPolicySnapshot,
	): Promise<void> {
		return this.#enqueue({
			kind: 'workspace-defaults',
			operation: 'workspace-defaults',
			scriptDefaults: { ...scriptDefaults },
			base,
		});
	}

	mutateProfile(
		change: ScriptPermissionProfileChange,
		base: WorkspaceScriptPolicySnapshot,
	): Promise<void> {
		return this.#enqueue({ kind: 'profile', operation: 'profile', change, base });
	}

	saveCliDefaults(cliDefaults: CliDefaults, base: WorkspaceScriptPolicySnapshot): Promise<void> {
		return this.#enqueue({
			kind: 'cli-defaults',
			operation: 'cli-defaults',
			cliDefaults: cloneCliDefaults(cliDefaults),
			base,
		});
	}

	#enqueue(input: MutationInput): Promise<void> {
		if (this.#disposed) {
			return Promise.reject(
				this.#operationError(
					{ kind: 'disposed', operation: input.operation, status: null, code: null },
					null,
				),
			);
		}
		if (this.#conflict) {
			return Promise.reject(this.#operationError(null, this.#conflict));
		}
		const token = getAuthToken();
		if (token !== this.#authToken) {
			this.#invalidateAuth(null, input.operation);
			return Promise.reject(
				this.#operationError(
					{ kind: 'auth-invalidated', operation: input.operation, status: null, code: null },
					null,
				),
			);
		}
		this.#error = null;
		return new Promise<void>((resolve, reject) => {
			const entry = {
				...input,
				token,
				settled: false,
				resolve,
				reject,
			} as Mutation;
			this.#queue.push(entry);
			this.#saving = true;
			void this.#pump();
		});
	}

	async #pump(): Promise<void> {
		if (this.#pumping || this.#active || this.#disposed || this.#conflict) {
			this.#resolveIdle();
			return;
		}
		const entry = this.#queue.shift();
		if (!entry) {
			this.#saving = false;
			this.#resolveIdle();
			return;
		}
		this.#pumping = true;
		this.#active = entry;
		this.#saving = true;
		const controller = new AbortController();
		this.#activeController = controller;
		const generation = this.#generation;
		const token = getAuthToken();
		let failure: PermissionsSettingsOperationError | null = null;
		try {
			if (token !== this.#authToken) {
				this.#invalidateAuth(null);
				failure = this.#operationError(
					{ kind: 'auth-invalidated', operation: entry.operation, status: null, code: null },
					null,
				);
			} else {
				this.#error = null;
				await this.#dispatch(entry, controller.signal, generation, token);
			}
		} catch (error) {
			failure =
				error instanceof PermissionsSettingsOperationError
					? error
					: this.#operationError(
							{
								kind: 'save-failed',
								operation: entry.operation,
								status: statusOf(error),
								code: codeOf(error),
							},
							null,
						);
		}
		if (this.#active === entry) {
			if (failure) {
				if (!failure.conflict && !failure.error) {
					this.#error = {
						kind: 'save-failed',
						operation: entry.operation,
						status: null,
						code: null,
					};
				} else if (failure.error) {
					this.#error = failure.error;
				}
			}
			this.#settle(entry, failure);
		}
		if (this.#active === entry) this.#active = null;
		if (this.#activeController === controller) this.#activeController = null;
		this.#pumping = false;
		if (this.#generation !== generation || this.#disposed) {
			this.#resolveIdle();
			return;
		}
		if (this.#conflict) {
			this.#drainQueueWithConflict(this.#conflict);
			this.#saving = false;
			this.#resolveIdle();
			return;
		}
		if (this.#queue.length === 0) {
			this.#saving = false;
			this.#resolveIdle();
			return;
		}
		void this.#pump();
	}

	async #dispatch(
		entry: Mutation,
		signal: AbortSignal,
		generation: number,
		token: string | null,
	): Promise<void> {
		if (entry.kind === 'feature') {
			await this.#dispatchFeature(entry, signal, generation, token);
			return;
		}
		if (entry.kind === 'profile') {
			await this.#dispatchProfile(entry, signal, generation, token);
			return;
		}
		await this.#dispatchWorkspace(entry, signal, generation, token);
	}

	async #dispatchFeature(
		entry: FeatureMutation,
		signal: AbortSignal,
		generation: number,
		token: string | null,
	): Promise<void> {
		const current = this.#settings.snapshot?.features.agentCommands;
		if (!current) {
			throw this.#operationError(
				{ kind: 'save-failed', operation: 'feature', status: null, code: null },
				null,
			);
		}
		for (const key of Object.keys(entry.patch) as AgentCommandSettingKey[]) {
			if (current[key] !== entry.base[key]) {
				throw this.#conflictFailure('feature', 'feature-changed');
			}
			if (
				key !== 'enabled' &&
				(current.scriptPolicyConfigured !== entry.base.scriptPolicyConfigured ||
					current.scriptsEnabled !== entry.base.scriptsEnabled)
			) {
				throw this.#conflictFailure('feature', 'feature-changed');
			}
		}
		const patched = entry.patch as PermissionsSettingsFeaturePatch;
		try {
			await this.#settings.update({ features: { agentCommands: patched } });
		} catch (error) {
			await this.#throwMutationFailure(error, 'feature', signal, generation, token);
		}
		this.#ensureCurrent(entry, generation, token);
		try {
			const snapshot = await getWorkspaceScriptPolicy(signal);
			this.#ensureCurrent(entry, generation, token);
			this.#publishSnapshot(snapshot);
			this.#conflict = null;
		} catch (error) {
			if (this.#handleAuthError(error, token)) {
				throw this.#operationError(
					{ kind: 'auth-invalidated', operation: 'feature', status: null, code: codeOf(error) },
					null,
				);
			}
			if (this.#generation !== generation || this.#disposed) throw error;
			this.#conflict = { kind: 'refresh-failed', operation: 'feature' };
		}
	}

	async #dispatchWorkspace(
		entry:
			ScriptsEnabledMutation | LocalReadsMutation | WorkspaceDefaultsMutation | CliDefaultsMutation,
		signal: AbortSignal,
		generation: number,
		token: string | null,
	): Promise<void> {
		const current = this.#snapshot;
		if (!current) {
			throw this.#operationError(
				{ kind: 'save-failed', operation: entry.operation, status: null, code: null },
				null,
			);
		}
		if (!this.#workspaceDraftIsCurrent(entry, current)) {
			throw this.#conflictFailure(entry.operation, 'policy-changed');
		}
		const request: SetWorkspaceScriptPermissionsRequest = {
			policyRevision: current.policyRevision,
			scriptsEnabled: entry.kind === 'scripts-enabled' ? entry.enabled : current.scriptsEnabled,
			scriptDefaults:
				entry.kind === 'workspace-defaults' ? { ...entry.scriptDefaults } : current.scriptDefaults,
			localScriptLimits:
				entry.kind === 'local-reads'
					? { allowWorkspaceReads: entry.allowWorkspaceReads }
					: current.localScriptLimits,
			cliDefaults:
				entry.kind === 'cli-defaults' ? cloneCliDefaults(entry.cliDefaults) : current.cliDefaults,
			...(entry.kind === 'cli-defaults' ? {} : { configureScriptPolicy: true }),
		};
		let saved: WorkspaceScriptPolicySnapshot;
		try {
			saved = await setWorkspaceScriptPermissions(request, signal);
		} catch (error) {
			await this.#throwMutationFailure(error, entry.operation, signal, generation, token);
			return;
		}
		this.#ensureCurrent(entry, generation, token);
		this.#publishSnapshot(saved);
		await this.#refreshSettingsAfterWrite(entry.operation, generation, token);
	}

	async #dispatchProfile(
		entry: ProfileMutation,
		signal: AbortSignal,
		generation: number,
		token: string | null,
	): Promise<void> {
		const current = this.#snapshot;
		if (!current) {
			throw this.#operationError(
				{ kind: 'save-failed', operation: 'profile', status: null, code: null },
				null,
			);
		}
		if (!this.#profileDraftIsCurrent(entry.change, entry.base, current)) {
			throw this.#conflictFailure('profile', 'policy-changed');
		}
		let saved: WorkspaceScriptPolicySnapshot;
		try {
			saved = await setScriptPermissionProfile(
				{
					policyRevision: current.policyRevision,
					change: entry.change,
				},
				signal,
			);
		} catch (error) {
			await this.#throwMutationFailure(error, 'profile', signal, generation, token);
			return;
		}
		this.#ensureCurrent(entry, generation, token);
		this.#publishSnapshot(saved);
		await this.#refreshSettingsAfterWrite('profile', generation, token);
	}

	#workspaceDraftIsCurrent(
		entry:
			ScriptsEnabledMutation | LocalReadsMutation | WorkspaceDefaultsMutation | CliDefaultsMutation,
		current: WorkspaceScriptPolicySnapshot,
	): boolean {
		if (entry.kind === 'cli-defaults') {
			return sameCliDefaults(current.cliDefaults, entry.base.cliDefaults);
		}
		if (
			current.scriptPolicyConfigured !== entry.base.scriptPolicyConfigured ||
			current.masterEnabled !== entry.base.masterEnabled
		) {
			return false;
		}
		const unconfiguredDefaultsMatch =
			current.scriptPolicyConfigured ||
			(sameDefaults(current.scriptDefaults, entry.base.scriptDefaults) &&
				sameDefaults(current.resolvedScriptDefaults, entry.base.resolvedScriptDefaults));
		switch (entry.kind) {
			case 'scripts-enabled':
				return current.scriptsEnabled === entry.base.scriptsEnabled && unconfiguredDefaultsMatch;
			case 'local-reads':
				return (
					current.localScriptLimits.allowWorkspaceReads ===
						entry.base.localScriptLimits.allowWorkspaceReads && unconfiguredDefaultsMatch
				);
			case 'workspace-defaults':
				return sameDefaults(current.scriptDefaults, entry.base.scriptDefaults);
		}
	}

	#profileDraftIsCurrent(
		change: ScriptPermissionProfileChange,
		base: WorkspaceScriptPolicySnapshot,
		current: WorkspaceScriptPolicySnapshot,
	): boolean {
		if (change.kind === 'create') {
			const id = change.profile.id;
			const name = profileNameKey(change.profile.name);
			const currentId = current.profiles.some((profile) => profile.id === id);
			const baseId = base.profiles.some((profile) => profile.id === id);
			const currentName = current.profiles.some((profile) => profileNameKey(profile.name) === name);
			const baseName = base.profiles.some((profile) => profileNameKey(profile.name) === name);
			return !((currentId && !baseId) || (currentName && !baseName));
		}
		const id = change.kind === 'update' ? change.profile.id : change.id;
		const baseProfile = base.profiles.find((profile) => profile.id === id);
		const currentProfile = current.profiles.find((profile) => profile.id === id);
		if (!baseProfile || !currentProfile || !sameProfile(baseProfile, currentProfile)) return false;
		if (change.kind === 'update') {
			const name = profileNameKey(change.profile.name);
			const currentName = current.profiles.some(
				(profile) => profile.id !== id && profileNameKey(profile.name) === name,
			);
			const baseName = base.profiles.some(
				(profile) => profile.id !== id && profileNameKey(profile.name) === name,
			);
			return !(currentName && !baseName);
		}
		return true;
	}

	async #refreshSettingsAfterWrite(
		operation: PermissionsSettingsOperation,
		generation: number,
		token: string | null,
	): Promise<void> {
		try {
			await this.#settings.refreshLatest();
			if (this.#generation !== generation || this.#disposed) return;
			if (getAuthToken() !== token) {
				this.#invalidateAuth(null);
				return;
			}
		} catch (error) {
			if (this.#handleAuthError(error, token)) return;
			if (this.#generation !== generation || this.#disposed) return;
			this.#conflict = { kind: 'refresh-failed', operation };
		}
	}

	async #throwMutationFailure(
		error: unknown,
		operation: PermissionsSettingsOperation,
		signal: AbortSignal,
		generation: number,
		token: string | null,
	): Promise<never> {
		if (this.#handleAuthError(error, token)) {
			throw this.#operationError(
				{ kind: 'auth-invalidated', operation, status: null, code: codeOf(error) },
				null,
			);
		}
		if (this.#generation !== generation || this.#disposed) {
			throw this.#operationError({ kind: 'disposed', operation, status: null, code: null }, null);
		}
		if (isPolicyConflict(error)) {
			const outcome = await this.#reconcile(signal, generation, token);
			this.#throwIfInterrupted(operation, generation, outcome);
			throw this.#conflictFailure(
				operation,
				outcome === 'ok' ? 'policy-changed' : 'refresh-failed',
			);
		}
		if (isDefiniteMutationFailure(error, { clientErrorOnly: 'coded' })) {
			throw this.#operationError(
				{ kind: 'save-failed', operation, status: statusOf(error), code: codeOf(error) },
				null,
			);
		}
		const outcome = await this.#reconcile(signal, generation, token);
		this.#throwIfInterrupted(operation, generation, outcome);
		throw this.#conflictFailure(operation, 'outcome-unknown');
	}

	async #reconcile(
		signal: AbortSignal,
		generation: number,
		token: string | null,
	): Promise<'ok' | 'failed' | 'auth'> {
		let refreshed = true;
		try {
			const snapshot = await getWorkspaceScriptPolicy(signal);
			if (this.#disposed) return 'failed';
			if (this.#generation !== generation) return 'auth';
			if (getAuthToken() !== token) {
				this.#invalidateAuth(null);
				return 'auth';
			}
			this.#publishSnapshot(snapshot);
		} catch (error) {
			if (this.#handleAuthError(error, token)) return 'auth';
			if (this.#disposed) return 'failed';
			if (this.#generation !== generation) return 'auth';
			refreshed = false;
		}
		try {
			await this.#settings.refreshLatest();
			if (this.#disposed) return 'failed';
			if (this.#generation !== generation) return 'auth';
			if (getAuthToken() !== token) {
				this.#invalidateAuth(null);
				return 'auth';
			}
		} catch (error) {
			if (this.#handleAuthError(error, token)) return 'auth';
			if (this.#disposed) return 'failed';
			if (this.#generation !== generation) return 'auth';
			refreshed = false;
		}
		return refreshed ? 'ok' : 'failed';
	}

	#throwIfInterrupted(
		operation: PermissionsSettingsOperation,
		generation: number,
		outcome: 'ok' | 'failed' | 'auth',
	): void {
		if (this.#disposed) {
			throw this.#operationError({ kind: 'disposed', operation, status: null, code: null }, null);
		}
		if (outcome === 'auth' || this.#generation !== generation) {
			throw this.#operationError(
				{ kind: 'auth-invalidated', operation, status: null, code: null },
				null,
			);
		}
	}

	#ensureCurrent(entry: Mutation, generation: number, token: string | null): void {
		if (this.#disposed) {
			throw this.#operationError(
				{ kind: 'disposed', operation: entry.operation, status: null, code: null },
				null,
			);
		}
		if (getAuthToken() !== token) {
			this.#invalidateAuth(null);
			throw this.#operationError(
				{ kind: 'auth-invalidated', operation: entry.operation, status: null, code: null },
				null,
			);
		}
		if (this.#generation !== generation) {
			throw this.#operationError(
				{ kind: 'auth-invalidated', operation: entry.operation, status: null, code: null },
				null,
			);
		}
	}

	#handleAuthError(error: unknown, token: string | null): boolean {
		if (getAuthToken() !== token) {
			this.#invalidateAuth(null);
			return true;
		}
		if (!isAuthFailure(error)) return false;
		this.#invalidateAuth(codeOf(error));
		return true;
	}

	#invalidateAuth(code: string | null, operation?: PermissionsSettingsOperation): void {
		if (this.#disposed) return;
		const pending: Mutation[] = [];
		if (this.#active) pending.push(this.#active);
		pending.push(...this.#queue);
		if (
			pending.length === 0 &&
			this.#snapshot === null &&
			this.#readController === null &&
			this.#error?.kind === 'auth-invalidated'
		)
			return;
		this.#generation += 1;
		this.#readController?.abort();
		this.#readController = null;
		this.#loading = false;
		this.#active = null;
		this.#activeController?.abort();
		this.#activeController = null;
		this.#queue = [];
		this.#saving = false;
		this.#snapshot = null;
		this.#conflict = null;
		this.#error = {
			kind: 'auth-invalidated',
			operation: pending[0]?.operation ?? operation ?? 'load',
			status: null,
			code,
		};
		for (const entry of pending) {
			this.#settle(
				entry,
				this.#operationError(
					{ kind: 'auth-invalidated', operation: entry.operation, status: null, code },
					null,
				),
			);
		}
		this.#resolveIdle();
	}

	#publishSnapshot(snapshot: WorkspaceScriptPolicySnapshot): void {
		this.#snapshot = snapshot;
		this.#snapshotEpoch += 1;
	}

	#readIsCurrent(
		request: AbortController,
		generation: number,
		token: string | null,
		epoch: number,
	): boolean {
		return (
			!this.#disposed &&
			this.#readController === request &&
			this.#generation === generation &&
			getAuthToken() === token &&
			this.#snapshotEpoch === epoch
		);
	}

	#conflictFailure(
		operation: PermissionsSettingsOperation,
		kind: PermissionsSettingsConflictKind,
	): PermissionsSettingsOperationError {
		const conflict: PermissionsSettingsConflict = { kind, operation };
		this.#conflict = conflict;
		return this.#operationError(null, conflict);
	}

	#drainQueueWithConflict(conflict: PermissionsSettingsConflict): void {
		const queued = this.#queue;
		this.#queue = [];
		for (const entry of queued) {
			this.#settle(
				entry,
				this.#operationError(null, {
					kind: conflict.kind,
					operation: entry.operation,
				}),
			);
		}
	}

	#settle(entry: Mutation, failure: PermissionsSettingsOperationError | null): void {
		if (entry.settled) return;
		entry.settled = true;
		if (failure) entry.reject(failure);
		else entry.resolve();
	}

	#operationError(
		error: PermissionsSettingsError | null,
		conflict: PermissionsSettingsConflict | null,
	): PermissionsSettingsOperationError {
		return new PermissionsSettingsOperationError(error, conflict);
	}

	#resolveIdle(): void {
		if (this.#active || this.#queue.length > 0 || this.#pumping) return;
		const waiters = this.#idleWaiters;
		this.#idleWaiters = [];
		for (const resolve of waiters) resolve();
	}

	#waitIdle(): Promise<void> {
		if (!this.#active && this.#queue.length === 0 && !this.#pumping) return Promise.resolve();
		return new Promise((resolve) => this.#idleWaiters.push(resolve));
	}
}
