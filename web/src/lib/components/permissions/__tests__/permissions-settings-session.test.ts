import { beforeEach, describe, expect, it, vi } from 'vitest';
import {
	getWorkspaceScriptPolicy,
	setScriptPermissionProfile,
	setWorkspaceScriptPermissions,
} from '$lib/api/script-permissions';
import { ApiError } from '$lib/api/client.js';
import {
	clearAuthToken,
	notifyAuthRejection,
	setAuthDispatchAvailable,
	setAuthToken,
} from '$lib/auth/session';
import type {
	CliDefaults,
	ScriptPermissionProfileChange,
	ScriptProfileRules,
	SetWorkspaceScriptPermissionsRequest,
	WorkspaceScriptPolicySnapshot,
} from '$shared/script-permissions';
import type { RemoteSettingsSnapshot } from '$shared/settings';
import { SCRIPT_PERMISSION_KEYS } from '$shared/script-permissions';
import {
	PermissionsSettingsOperationError,
	PermissionsSettingsSession,
} from '../permissions-settings-session.svelte';
import {
	DEFAULT_CLI_DEFAULTS,
	RESOLVED_DEFAULTS,
	makeAgentCommands,
	makeProfile,
	makeRemoteSettings,
	makeWorkspaceSnapshot,
	createRemoteSettingsHarness,
} from './permissions-settings-session-fixture';

vi.mock('$lib/api/script-permissions', () => ({
	getWorkspaceScriptPolicy: vi.fn(),
	setWorkspaceScriptPermissions: vi.fn(),
	setScriptPermissionProfile: vi.fn(),
}));

const AUTH_TOKEN = 'synthetic-token-one';
const PROFILE_ID = '11111111-1111-4111-8111-111111111111';

const completeRules = (value: 'allow' | 'deny' = 'deny'): ScriptProfileRules =>
	Object.fromEntries(SCRIPT_PERMISSION_KEYS.map((key) => [key, value])) as ScriptProfileRules;

const customProfile = makeProfile(PROFILE_ID, 'Support', completeRules());

function savedWorkspace(
	request: SetWorkspaceScriptPermissionsRequest,
	previous: WorkspaceScriptPolicySnapshot,
	policyRevision: string,
	overrides: Partial<WorkspaceScriptPolicySnapshot> = {},
): WorkspaceScriptPolicySnapshot {
	const { configureScriptPolicy: _configure, ...policy } = request;
	return {
		...previous,
		...policy,
		scriptPolicyConfigured:
			previous.scriptPolicyConfigured ||
			request.configureScriptPolicy === true ||
			request.scriptsEnabled !== previous.scriptsEnabled ||
			JSON.stringify(request.scriptDefaults) !== JSON.stringify(previous.scriptDefaults) ||
			request.localScriptLimits.allowWorkspaceReads !==
				previous.localScriptLimits.allowWorkspaceReads,
		policyRevision,
		...overrides,
	};
}

async function waitForSnapshot(
	session: PermissionsSettingsSession,
	policyRevision: string,
): Promise<void> {
	await vi.waitFor(() => expect(session.snapshot?.policyRevision).toBe(policyRevision));
}

beforeEach(() => {
	vi.clearAllMocks();
	localStorage.clear();
	clearAuthToken();
	setAuthDispatchAvailable(true);
	setAuthToken(AUTH_TOKEN);
});

describe('load lifecycle', () => {
	it('loads the workspace snapshot once and keeps loading state reactive', async () => {
		const initial = makeWorkspaceSnapshot();
		const loaded = Promise.withResolvers<WorkspaceScriptPolicySnapshot>();
		vi.mocked(getWorkspaceScriptPolicy).mockReturnValueOnce(loaded.promise);
		const settings = createRemoteSettingsHarness();
		const session = new PermissionsSettingsSession({ settings });
		expect(session.snapshot).toBeNull();
		expect(session.loading).toBe(false);
		const cleanup = session.initialize();
		session.initialize();
		expect(session.loading).toBe(true);
		expect(getWorkspaceScriptPolicy).toHaveBeenCalledOnce();
		loaded.resolve(initial);
		await waitForSnapshot(session, '10');
		expect(session.loading).toBe(false);
		expect(session.error).toBeNull();
		expect(session.snapshot).toEqual(initial);
		cleanup();
		expect(session.snapshot).toBeNull();
	});

	it('records a typed load failure and clears it on a successful retry', async () => {
		vi.mocked(getWorkspaceScriptPolicy)
			.mockRejectedValueOnce(new ApiError(503, 'Unavailable', 'UNAVAILABLE', undefined, true))
			.mockResolvedValueOnce(makeWorkspaceSnapshot());
		const session = new PermissionsSettingsSession({ settings: createRemoteSettingsHarness() });
		session.initialize();
		await vi.waitFor(() =>
			expect(session.error).toEqual({
				kind: 'load-failed',
				operation: 'load',
				status: 503,
				code: 'UNAVAILABLE',
			}),
		);
		expect(session.snapshot).toBeNull();
		expect(session.loading).toBe(false);
		await session.refresh();
		expect(session.error).toBeNull();
		expect(session.snapshot?.policyRevision).toBe('10');
		session.dispose();
	});

	it('aborts a pending read on dispose and rejects stale callbacks', async () => {
		const loaded = Promise.withResolvers<WorkspaceScriptPolicySnapshot>();
		vi.mocked(getWorkspaceScriptPolicy).mockReturnValueOnce(loaded.promise);
		const session = new PermissionsSettingsSession({ settings: createRemoteSettingsHarness() });
		session.initialize();
		const signal = vi.mocked(getWorkspaceScriptPolicy).mock.calls[0][0];
		expect(signal.aborted).toBe(false);
		session.dispose();
		expect(signal.aborted).toBe(true);
		loaded.resolve(makeWorkspaceSnapshot());
		await Promise.resolve();
		expect(session.snapshot).toBeNull();
		expect(session.loading).toBe(false);
	});
});

describe('workspace mutation queue', () => {
	it('serializes queued writes, rebases disjoint patches and refreshes confirmed readers', async () => {
		const initial = makeWorkspaceSnapshot();
		vi.mocked(getWorkspaceScriptPolicy).mockResolvedValueOnce(initial);
		const settings = createRemoteSettingsHarness();
		const session = new PermissionsSettingsSession({ settings });
		session.initialize();
		await waitForSnapshot(session, '10');
		const first = Promise.withResolvers<WorkspaceScriptPolicySnapshot>();
		const second = Promise.withResolvers<WorkspaceScriptPolicySnapshot>();
		const third = Promise.withResolvers<WorkspaceScriptPolicySnapshot>();
		vi.mocked(setWorkspaceScriptPermissions)
			.mockReturnValueOnce(first.promise)
			.mockReturnValueOnce(second.promise);
		vi.mocked(setScriptPermissionProfile).mockReturnValueOnce(third.promise);

		const localReads = session.setLocalReads(true, initial);
		const cliDefaults: CliDefaults = { scope: 'all-executors', rules: { transcripts: 'allow' } };
		const cliSave = session.saveCliDefaults(cliDefaults, initial);
		const profileChange: ScriptPermissionProfileChange = { kind: 'create', profile: customProfile };
		const profileSave = session.mutateProfile(profileChange, initial);

		expect(session.saving).toBe(true);
		expect(setWorkspaceScriptPermissions).toHaveBeenCalledOnce();
		expect(setWorkspaceScriptPermissions).toHaveBeenCalledWith(
			{
				policyRevision: '10',
				scriptsEnabled: false,
				scriptDefaults: { read_chat: 'deny' },
				localScriptLimits: { allowWorkspaceReads: true },
				cliDefaults: DEFAULT_CLI_DEFAULTS,
				configureScriptPolicy: true,
			},
			expect.any(AbortSignal),
		);

		const afterLocal = savedWorkspace(
			vi.mocked(setWorkspaceScriptPermissions).mock.calls[0][0],
			initial,
			'11',
		);
		first.resolve(afterLocal);
		await localReads;
		await vi.waitFor(() => expect(settings.refreshLatest).toHaveBeenCalledOnce());
		await vi.waitFor(() => expect(setWorkspaceScriptPermissions).toHaveBeenCalledTimes(2));
		expect(setScriptPermissionProfile).not.toHaveBeenCalled();
		expect(setWorkspaceScriptPermissions).toHaveBeenLastCalledWith(
			{
				policyRevision: '11',
				scriptsEnabled: false,
				scriptDefaults: { read_chat: 'deny' },
				localScriptLimits: { allowWorkspaceReads: true },
				cliDefaults,
			},
			expect.any(AbortSignal),
		);

		const afterCli = savedWorkspace(
			vi.mocked(setWorkspaceScriptPermissions).mock.calls[1][0],
			afterLocal,
			'12',
		);
		second.resolve(afterCli);
		await cliSave;
		await vi.waitFor(() => expect(settings.refreshLatest).toHaveBeenCalledTimes(2));
		await vi.waitFor(() => expect(setScriptPermissionProfile).toHaveBeenCalledOnce());
		expect(setScriptPermissionProfile).toHaveBeenCalledWith(
			{
				policyRevision: '12',
				change: profileChange,
			},
			expect.any(AbortSignal),
		);

		const afterProfile = { ...afterCli, policyRevision: '13', profiles: [customProfile] };
		third.resolve(afterProfile);
		await profileSave;
		await vi.waitFor(() => expect(settings.refreshLatest).toHaveBeenCalledTimes(3));
		expect(session.snapshot).toEqual(afterProfile);
		expect(session.saving).toBe(false);
		expect(session.error).toBeNull();
		expect(session.conflict).toBeNull();
		session.dispose();
	});

	it('sends script setup transitions only for deliberate script saves', async () => {
		const initial = makeWorkspaceSnapshot();
		vi.mocked(getWorkspaceScriptPolicy).mockResolvedValueOnce(initial);
		const session = new PermissionsSettingsSession({ settings: createRemoteSettingsHarness() });
		session.initialize();
		await waitForSnapshot(session, '10');
		let revision = 10;
		vi.mocked(setWorkspaceScriptPermissions).mockImplementation(async (request) => {
			const previous = session.snapshot!;
			revision += 1;
			return savedWorkspace(request, previous, String(revision));
		});

		await session.setScriptEnabled(true, initial);
		expect(vi.mocked(setWorkspaceScriptPermissions).mock.calls[0][0]).toMatchObject({
			scriptsEnabled: true,
			configureScriptPolicy: true,
		});
		const afterEnable = session.snapshot!;
		await session.applyWorkspaceDefaults(completeRules('allow'), afterEnable);
		expect(vi.mocked(setWorkspaceScriptPermissions).mock.calls[1][0]).toMatchObject({
			scriptDefaults: completeRules('allow'),
			configureScriptPolicy: true,
		});
		const afterDefaults = session.snapshot!;
		await session.saveCliDefaults(
			{ scope: 'this-executor', rules: { transcripts: 'deny' } },
			afterDefaults,
		);
		expect(vi.mocked(setWorkspaceScriptPermissions).mock.calls[2][0]).toEqual({
			policyRevision: '12',
			scriptsEnabled: true,
			scriptDefaults: completeRules('allow'),
			localScriptLimits: { allowWorkspaceReads: false },
			cliDefaults: { scope: 'this-executor', rules: { transcripts: 'deny' } },
		});
		session.dispose();
	});

	it('refreshes the workspace revision after a disjoint feature patch before dispatching the next write', async () => {
		const initial = makeWorkspaceSnapshot({ scriptPolicyConfigured: true });
		const afterFeature = makeWorkspaceSnapshot({
			policyRevision: '11',
			scriptPolicyConfigured: true,
		});
		vi.mocked(getWorkspaceScriptPolicy)
			.mockResolvedValueOnce(initial)
			.mockResolvedValueOnce(afterFeature);
		const commands = makeAgentCommands({ scriptPolicyConfigured: true });
		const settings = createRemoteSettingsHarness(makeRemoteSettings(commands));
		const session = new PermissionsSettingsSession({ settings });
		session.initialize();
		await waitForSnapshot(session, '10');
		const saved = Promise.withResolvers<WorkspaceScriptPolicySnapshot>();
		vi.mocked(setWorkspaceScriptPermissions).mockReturnValueOnce(saved.promise);

		const featureSave = session.saveFeature({ sendMessage: false }, commands);
		const localReads = session.setLocalReads(true, initial);

		expect(settings.update).toHaveBeenCalledExactlyOnceWith({
			features: { agentCommands: { sendMessage: false } },
		});
		await vi.waitFor(() => expect(getWorkspaceScriptPolicy).toHaveBeenCalledTimes(2));
		await featureSave;
		expect(session.snapshot).toEqual(afterFeature);
		await vi.waitFor(() => expect(setWorkspaceScriptPermissions).toHaveBeenCalledOnce());
		expect(vi.mocked(setWorkspaceScriptPermissions).mock.calls[0][0]).toMatchObject({
			policyRevision: '11',
			localScriptLimits: { allowWorkspaceReads: true },
			configureScriptPolicy: true,
		});
		saved.resolve({
			...afterFeature,
			policyRevision: '12',
			localScriptLimits: { allowWorkspaceReads: true },
		});
		await localReads;
		expect(session.snapshot?.policyRevision).toBe('12');
		session.dispose();
	});

	it('requires review for queued script enable, local reads and defaults after a legacy feature widens derived defaults', async () => {
		const initial = makeWorkspaceSnapshot({
			scriptDefaults: { send_message: 'deny', read_chat: 'deny' },
			resolvedScriptDefaults: { ...RESOLVED_DEFAULTS, send_message: 'deny' },
		});
		const afterFeature = makeWorkspaceSnapshot({
			policyRevision: '11',
			scriptDefaults: { read_chat: 'deny' },
			resolvedScriptDefaults: { ...RESOLVED_DEFAULTS },
		});
		vi.mocked(getWorkspaceScriptPolicy)
			.mockResolvedValueOnce(initial)
			.mockResolvedValueOnce(afterFeature);
		const commands = makeAgentCommands({ sendMessage: false });
		const settings = createRemoteSettingsHarness(makeRemoteSettings(commands));
		const session = new PermissionsSettingsSession({ settings });
		session.initialize();
		await waitForSnapshot(session, '10');

		const featureSave = session.saveFeature({ sendMessage: true }, commands);
		const scriptEnable = session.setScriptEnabled(true, initial);
		const localReads = session.setLocalReads(true, initial);
		const workspaceDefaults = session.applyWorkspaceDefaults(completeRules('allow'), initial);

		await featureSave;
		await expect(scriptEnable).rejects.toMatchObject({
			conflict: { kind: 'policy-changed', operation: 'scripts-enabled' },
		});
		await expect(localReads).rejects.toMatchObject({
			conflict: { kind: 'policy-changed', operation: 'local-reads' },
		});
		await expect(workspaceDefaults).rejects.toMatchObject({
			conflict: { kind: 'policy-changed', operation: 'workspace-defaults' },
		});
		expect(setWorkspaceScriptPermissions).not.toHaveBeenCalled();
		expect(session.snapshot).toEqual(afterFeature);
		expect(session.conflict).toEqual({ kind: 'policy-changed', operation: 'scripts-enabled' });
		session.dispose();
	});

	it('requires review for queued script enable and local reads when unconfigured resolved defaults changed', async () => {
		const initial = makeWorkspaceSnapshot();
		const afterFeature = makeWorkspaceSnapshot({
			policyRevision: '11',
			resolvedScriptDefaults: { ...RESOLVED_DEFAULTS, list_chats: 'allow' },
		});
		vi.mocked(getWorkspaceScriptPolicy)
			.mockResolvedValueOnce(initial)
			.mockResolvedValueOnce(afterFeature);
		const settings = createRemoteSettingsHarness();
		const session = new PermissionsSettingsSession({ settings });
		session.initialize();
		await waitForSnapshot(session, '10');

		const featureSave = session.saveFeature({ sendMessage: true }, makeAgentCommands());
		const scriptEnable = session.setScriptEnabled(true, initial);
		const localReads = session.setLocalReads(true, initial);

		await featureSave;
		await expect(scriptEnable).rejects.toMatchObject({
			conflict: { kind: 'policy-changed', operation: 'scripts-enabled' },
		});
		await expect(localReads).rejects.toMatchObject({
			conflict: { kind: 'policy-changed', operation: 'local-reads' },
		});
		expect(setWorkspaceScriptPermissions).not.toHaveBeenCalled();
		expect(session.snapshot).toEqual(afterFeature);
		session.dispose();
	});

	it('requires review for queued script enable, local reads and defaults after the master switch is disabled', async () => {
		const initial = makeWorkspaceSnapshot();
		const afterFeature = makeWorkspaceSnapshot({ policyRevision: '11', masterEnabled: false });
		vi.mocked(getWorkspaceScriptPolicy)
			.mockResolvedValueOnce(initial)
			.mockResolvedValueOnce(afterFeature);
		const settings = createRemoteSettingsHarness();
		const session = new PermissionsSettingsSession({ settings });
		session.initialize();
		await waitForSnapshot(session, '10');

		const featureSave = session.saveFeature({ enabled: false }, makeAgentCommands());
		const scriptEnable = session.setScriptEnabled(true, initial);
		const localReads = session.setLocalReads(true, initial);
		const workspaceDefaults = session.applyWorkspaceDefaults(completeRules('allow'), initial);

		await featureSave;
		await expect(scriptEnable).rejects.toMatchObject({
			conflict: { kind: 'policy-changed', operation: 'scripts-enabled' },
		});
		await expect(localReads).rejects.toMatchObject({
			conflict: { kind: 'policy-changed', operation: 'local-reads' },
		});
		await expect(workspaceDefaults).rejects.toMatchObject({
			conflict: { kind: 'policy-changed', operation: 'workspace-defaults' },
		});
		expect(setWorkspaceScriptPermissions).not.toHaveBeenCalled();
		expect(session.snapshot).toEqual(afterFeature);
		expect(session.conflict).toEqual({ kind: 'policy-changed', operation: 'scripts-enabled' });
		session.dispose();
	});

	it('pauses with a refresh conflict when the workspace cannot be refreshed after a feature patch', async () => {
		const initial = makeWorkspaceSnapshot();
		vi.mocked(getWorkspaceScriptPolicy)
			.mockResolvedValueOnce(initial)
			.mockRejectedValueOnce(new Error('refresh unavailable'));
		const settings = createRemoteSettingsHarness();
		const session = new PermissionsSettingsSession({ settings });
		session.initialize();
		await waitForSnapshot(session, '10');

		const featureSave = session.saveFeature({ enabled: false }, makeAgentCommands());
		const queued = session.setLocalReads(true, initial);
		await featureSave;
		await expect(queued).rejects.toMatchObject({
			conflict: { kind: 'refresh-failed', operation: 'local-reads' },
		});
		expect(session.conflict).toEqual({ kind: 'refresh-failed', operation: 'feature' });
		expect(setWorkspaceScriptPermissions).not.toHaveBeenCalled();
		expect(session.saving).toBe(false);
		session.dispose();
	});
});

describe('draft conflicts and uncertain writes', () => {
	it('rejects a stale local draft before dispatch and requires refresh review', async () => {
		const initial = makeWorkspaceSnapshot();
		const external = makeWorkspaceSnapshot({
			policyRevision: '11',
			localScriptLimits: { allowWorkspaceReads: true },
		});
		vi.mocked(getWorkspaceScriptPolicy)
			.mockResolvedValueOnce(initial)
			.mockResolvedValueOnce(external)
			.mockResolvedValueOnce({ ...external, policyRevision: '12' });
		const session = new PermissionsSettingsSession({ settings: createRemoteSettingsHarness() });
		session.initialize();
		await waitForSnapshot(session, '10');
		await session.refresh();
		expect(session.snapshot?.policyRevision).toBe('11');

		await expect(session.setLocalReads(false, initial)).rejects.toMatchObject({
			conflict: { kind: 'policy-changed', operation: 'local-reads' },
		});
		expect(setWorkspaceScriptPermissions).not.toHaveBeenCalled();
		expect(session.conflict).toEqual({ kind: 'policy-changed', operation: 'local-reads' });
		await expect(session.saveCliDefaults(DEFAULT_CLI_DEFAULTS, initial)).rejects.toMatchObject({
			conflict: { kind: 'policy-changed', operation: 'local-reads' },
		});
		expect(setWorkspaceScriptPermissions).not.toHaveBeenCalled();

		await session.refresh();
		expect(session.conflict).toBeNull();
		expect(session.snapshot?.policyRevision).toBe('12');
		session.dispose();
	});

	it('refreshes context after a 409 and rejects queued siblings without retrying', async () => {
		const initial = makeWorkspaceSnapshot();
		const refreshed = makeWorkspaceSnapshot({
			policyRevision: '11',
			scriptDefaults: { read_chat: 'allow' },
		});
		vi.mocked(getWorkspaceScriptPolicy)
			.mockResolvedValueOnce(initial)
			.mockResolvedValueOnce(refreshed);
		vi.mocked(setWorkspaceScriptPermissions).mockRejectedValueOnce(
			new ApiError(409, 'Workspace script policy changed', 'SCRIPT_POLICY_CHANGED'),
		);
		const settings = createRemoteSettingsHarness();
		const session = new PermissionsSettingsSession({ settings });
		session.initialize();
		await waitForSnapshot(session, '10');

		const first = session.setLocalReads(true, initial);
		const second = session.saveCliDefaults({ scope: 'all-executors', rules: {} }, initial);
		await expect(first).rejects.toBeInstanceOf(PermissionsSettingsOperationError);
		await expect(first).rejects.toMatchObject({
			conflict: { kind: 'policy-changed', operation: 'local-reads' },
		});
		await expect(second).rejects.toMatchObject({
			conflict: { kind: 'policy-changed', operation: 'cli-defaults' },
		});
		expect(setWorkspaceScriptPermissions).toHaveBeenCalledOnce();
		expect(settings.refreshLatest).toHaveBeenCalledOnce();
		expect(session.snapshot).toEqual(refreshed);
		expect(session.conflict).toEqual({ kind: 'policy-changed', operation: 'local-reads' });
		session.dispose();
	});

	it('pauses an uncertain write, reconciles context once, and never auto-retries', async () => {
		const initial = makeWorkspaceSnapshot();
		const reconciled = makeWorkspaceSnapshot({
			policyRevision: '11',
			localScriptLimits: { allowWorkspaceReads: true },
		});
		vi.mocked(getWorkspaceScriptPolicy)
			.mockResolvedValueOnce(initial)
			.mockResolvedValueOnce(reconciled);
		vi.mocked(setWorkspaceScriptPermissions).mockRejectedValueOnce(new Error('connection reset'));
		const settings = createRemoteSettingsHarness();
		const session = new PermissionsSettingsSession({ settings });
		session.initialize();
		await waitForSnapshot(session, '10');

		const write = session.setLocalReads(true, initial);
		await expect(write).rejects.toMatchObject({
			conflict: { kind: 'outcome-unknown', operation: 'local-reads' },
		});
		expect(setWorkspaceScriptPermissions).toHaveBeenCalledOnce();
		expect(getWorkspaceScriptPolicy).toHaveBeenCalledTimes(2);
		expect(settings.refreshLatest).toHaveBeenCalledOnce();
		expect(session.snapshot).toEqual(reconciled);
		expect(session.conflict).toEqual({ kind: 'outcome-unknown', operation: 'local-reads' });
		session.dispose();
	});

	it('keeps definite failures as typed save errors without pausing the queue', async () => {
		const initial = makeWorkspaceSnapshot();
		vi.mocked(getWorkspaceScriptPolicy).mockResolvedValueOnce(initial);
		const settings = createRemoteSettingsHarness();
		const session = new PermissionsSettingsSession({ settings });
		session.initialize();
		await waitForSnapshot(session, '10');
		vi.mocked(setWorkspaceScriptPermissions)
			.mockRejectedValueOnce(new ApiError(400, 'Invalid policy', 'VALIDATION_FAILED'))
			.mockResolvedValueOnce({
				...initial,
				policyRevision: '11',
				cliDefaults: { scope: 'all-executors', rules: { transcripts: 'allow' } },
			});

		const failed = session.setLocalReads(true, initial);
		const next = session.saveCliDefaults(
			{ scope: 'all-executors', rules: { transcripts: 'allow' } },
			initial,
		);
		await expect(failed).rejects.toMatchObject({
			error: {
				kind: 'save-failed',
				operation: 'local-reads',
				status: 400,
				code: 'VALIDATION_FAILED',
			},
			conflict: null,
		});
		await next;
		expect(session.error).toBeNull();
		expect(session.snapshot?.policyRevision).toBe('11');
		expect(setWorkspaceScriptPermissions).toHaveBeenCalledTimes(2);
		session.dispose();
	});
});

describe('profile mutations', () => {
	it('rejects stale create, update and delete drafts before dispatch', async () => {
		const emptyBase = makeWorkspaceSnapshot();
		const initial = makeWorkspaceSnapshot({ profiles: [customProfile] });
		vi.mocked(getWorkspaceScriptPolicy).mockResolvedValue(emptyBase);
		const session = new PermissionsSettingsSession({ settings: createRemoteSettingsHarness() });
		session.initialize();
		await waitForSnapshot(session, '10');

		vi.mocked(getWorkspaceScriptPolicy).mockResolvedValue(initial);
		await session.refresh();
		const duplicateId: ScriptPermissionProfileChange = {
			kind: 'create',
			profile: makeProfile(PROFILE_ID, 'Another', completeRules()),
		};
		await expect(session.mutateProfile(duplicateId, emptyBase)).rejects.toMatchObject({
			conflict: { kind: 'policy-changed', operation: 'profile' },
		});
		await session.refresh();
		expect(session.conflict).toBeNull();

		const duplicateName: ScriptPermissionProfileChange = {
			kind: 'create',
			profile: makeProfile('22222222-2222-4222-8222-222222222222', 'Support', completeRules()),
		};
		await expect(session.mutateProfile(duplicateName, emptyBase)).rejects.toMatchObject({
			conflict: { kind: 'policy-changed', operation: 'profile' },
		});
		await session.refresh();
		expect(session.conflict).toBeNull();

		const edited = makeProfile(PROFILE_ID, 'Support updated', completeRules('allow'));
		const updatedBase = makeWorkspaceSnapshot({
			policyRevision: '11',
			profiles: [edited],
		});
		vi.mocked(getWorkspaceScriptPolicy).mockResolvedValue(updatedBase);
		await session.refresh();
		const staleUpdate: ScriptPermissionProfileChange = { kind: 'update', profile: edited };
		await expect(session.mutateProfile(staleUpdate, initial)).rejects.toMatchObject({
			conflict: { kind: 'policy-changed', operation: 'profile' },
		});
		await session.refresh();
		expect(session.conflict).toBeNull();
		const staleDelete: ScriptPermissionProfileChange = { kind: 'delete', id: PROFILE_ID };
		await expect(session.mutateProfile(staleDelete, initial)).rejects.toMatchObject({
			conflict: { kind: 'policy-changed', operation: 'profile' },
		});
		expect(setScriptPermissionProfile).not.toHaveBeenCalled();
		session.dispose();
	});

	it('forwards profile validation failures as typed save errors without conflict', async () => {
		const initial = makeWorkspaceSnapshot({ profiles: [customProfile] });
		vi.mocked(getWorkspaceScriptPolicy).mockResolvedValue(initial);
		vi.mocked(setScriptPermissionProfile).mockRejectedValueOnce(
			new ApiError(400, 'Profile name is already used', 'VALIDATION_FAILED'),
		);
		const session = new PermissionsSettingsSession({ settings: createRemoteSettingsHarness() });
		session.initialize();
		await waitForSnapshot(session, '10');
		const duplicateName: ScriptPermissionProfileChange = {
			kind: 'create',
			profile: makeProfile('22222222-2222-4222-8222-222222222222', 'Support', completeRules()),
		};
		await expect(session.mutateProfile(duplicateName, initial)).rejects.toMatchObject({
			error: { kind: 'save-failed', operation: 'profile', status: 400, code: 'VALIDATION_FAILED' },
			conflict: null,
		});
		expect(setScriptPermissionProfile).toHaveBeenCalledOnce();
		expect(session.conflict).toBeNull();
		session.dispose();
	});

	it('rebases a queued profile update after a disjoint workspace save', async () => {
		const initial = makeWorkspaceSnapshot({ profiles: [customProfile] });
		vi.mocked(getWorkspaceScriptPolicy).mockResolvedValueOnce(initial);
		const settings = createRemoteSettingsHarness();
		const session = new PermissionsSettingsSession({ settings });
		session.initialize();
		await waitForSnapshot(session, '10');
		const edited = makeProfile(PROFILE_ID, 'Support updated', completeRules('allow'));
		const change: ScriptPermissionProfileChange = { kind: 'update', profile: edited };
		vi.mocked(setWorkspaceScriptPermissions).mockResolvedValueOnce({
			...initial,
			policyRevision: '11',
			localScriptLimits: { allowWorkspaceReads: true },
		});
		vi.mocked(setScriptPermissionProfile).mockResolvedValueOnce({
			...initial,
			policyRevision: '12',
			localScriptLimits: { allowWorkspaceReads: true },
			profiles: [edited],
		});

		const localReads = session.setLocalReads(true, initial);
		const profileSave = session.mutateProfile(change, initial);
		await localReads;
		await profileSave;
		expect(setScriptPermissionProfile).toHaveBeenCalledExactlyOnceWith(
			{
				policyRevision: '11',
				change,
			},
			expect.any(AbortSignal),
		);
		expect(settings.refreshLatest).toHaveBeenCalledTimes(2);
		expect(session.snapshot?.profiles).toEqual([edited]);
		expect(session.snapshot?.policyRevision).toBe('12');
		session.dispose();
	});

	it('refreshes context after a profile 409 conflict', async () => {
		const initial = makeWorkspaceSnapshot({ profiles: [customProfile] });
		const refreshed = makeWorkspaceSnapshot({
			policyRevision: '11',
			profiles: [
				customProfile,
				makeProfile('22222222-2222-4222-8222-222222222222', 'Other', completeRules()),
			],
		});
		vi.mocked(getWorkspaceScriptPolicy)
			.mockResolvedValueOnce(initial)
			.mockResolvedValueOnce(refreshed);
		vi.mocked(setScriptPermissionProfile).mockRejectedValueOnce(
			new ApiError(409, 'Workspace script policy changed', 'SCRIPT_POLICY_CHANGED'),
		);
		const settings = createRemoteSettingsHarness();
		const session = new PermissionsSettingsSession({ settings });
		session.initialize();
		await waitForSnapshot(session, '10');
		const change: ScriptPermissionProfileChange = {
			kind: 'delete',
			id: PROFILE_ID,
		};
		await expect(session.mutateProfile(change, initial)).rejects.toMatchObject({
			conflict: { kind: 'policy-changed', operation: 'profile' },
		});
		expect(setScriptPermissionProfile).toHaveBeenCalledOnce();
		expect(session.snapshot).toEqual(refreshed);
		expect(session.conflict).toEqual({ kind: 'policy-changed', operation: 'profile' });
		session.dispose();
	});

	it('refreshes after an unknown profile reply before requiring review', async () => {
		const initial = makeWorkspaceSnapshot();
		const reconciled = makeWorkspaceSnapshot({ policyRevision: '11', profiles: [customProfile] });
		vi.mocked(getWorkspaceScriptPolicy)
			.mockResolvedValueOnce(initial)
			.mockResolvedValueOnce(reconciled);
		vi.mocked(setScriptPermissionProfile).mockRejectedValueOnce(new Error('socket closed'));
		const settings = createRemoteSettingsHarness();
		const session = new PermissionsSettingsSession({ settings });
		session.initialize();
		await waitForSnapshot(session, '10');

		const change: ScriptPermissionProfileChange = { kind: 'create', profile: customProfile };
		await expect(session.mutateProfile(change, initial)).rejects.toMatchObject({
			conflict: { kind: 'outcome-unknown', operation: 'profile' },
		});
		expect(setScriptPermissionProfile).toHaveBeenCalledOnce();
		expect(getWorkspaceScriptPolicy).toHaveBeenCalledTimes(2);
		expect(settings.refreshLatest).toHaveBeenCalledOnce();
		expect(session.snapshot).toEqual(reconciled);
		expect(session.conflict).toEqual({ kind: 'outcome-unknown', operation: 'profile' });
		session.dispose();
	});
});

describe('feature conflicts', () => {
	it('rejects overlapping feature edits and legacy switches after policy configuration', async () => {
		vi.mocked(getWorkspaceScriptPolicy).mockResolvedValue(makeWorkspaceSnapshot());
		const settings = createRemoteSettingsHarness();
		const session = new PermissionsSettingsSession({ settings });
		session.initialize();
		await waitForSnapshot(session, '10');

		settings.setSnapshot(makeRemoteSettings(makeAgentCommands({ chatIdDiscovery: false }), 11));
		await expect(
			session.saveFeature({ chatIdDiscovery: true }, makeAgentCommands()),
		).rejects.toMatchObject({
			conflict: { kind: 'feature-changed', operation: 'feature' },
		});
		expect(settings.update).not.toHaveBeenCalled();
		await session.refresh();
		expect(session.conflict).toBeNull();

		settings.setSnapshot(
			makeRemoteSettings(
				makeAgentCommands({
					scriptPolicyConfigured: true,
					scriptsEnabled: true,
				}),
				11,
			),
		);
		await expect(
			session.saveFeature({ sendMessage: false }, makeAgentCommands()),
		).rejects.toMatchObject({
			conflict: { kind: 'feature-changed', operation: 'feature' },
		});
		expect(settings.update).not.toHaveBeenCalled();
		session.dispose();
	});
});

describe('conflict refresh', () => {
	it('keeps the initial load and non-conflict refresh to a single workspace read', async () => {
		const initial = makeWorkspaceSnapshot();
		const refreshed = makeWorkspaceSnapshot({ policyRevision: '11' });
		vi.mocked(getWorkspaceScriptPolicy)
			.mockResolvedValueOnce(initial)
			.mockResolvedValueOnce(refreshed);
		const settings = createRemoteSettingsHarness();
		const session = new PermissionsSettingsSession({ settings });
		session.initialize();
		await waitForSnapshot(session, '10');
		expect(settings.refreshLatest).not.toHaveBeenCalled();
		await session.refresh();
		expect(session.snapshot?.policyRevision).toBe('11');
		expect(getWorkspaceScriptPolicy).toHaveBeenCalledTimes(2);
		expect(settings.refreshLatest).not.toHaveBeenCalled();
		expect(settings.update).not.toHaveBeenCalled();
		expect(setWorkspaceScriptPermissions).not.toHaveBeenCalled();
		expect(setScriptPermissionProfile).not.toHaveBeenCalled();
		session.dispose();
	});

	it('refreshes settings and workspace before clearing a refresh-failed conflict without replaying writes', async () => {
		const initial = makeWorkspaceSnapshot();
		const refreshed = makeWorkspaceSnapshot({ policyRevision: '11', masterEnabled: false });
		vi.mocked(getWorkspaceScriptPolicy)
			.mockResolvedValueOnce(initial)
			.mockRejectedValueOnce(new Error('refresh unavailable'))
			.mockResolvedValueOnce(refreshed);
		const settings = createRemoteSettingsHarness();
		const session = new PermissionsSettingsSession({ settings });
		session.initialize();
		await waitForSnapshot(session, '10');
		await session.saveFeature({ enabled: false }, makeAgentCommands());
		expect(session.conflict).toEqual({ kind: 'refresh-failed', operation: 'feature' });
		expect(settings.update).toHaveBeenCalledOnce();

		await session.refresh();

		expect(settings.refreshLatest).toHaveBeenCalledOnce();
		expect(getWorkspaceScriptPolicy).toHaveBeenCalledTimes(3);
		expect(session.conflict).toBeNull();
		expect(session.snapshot).toEqual(refreshed);
		expect(settings.update).toHaveBeenCalledOnce();
		expect(setWorkspaceScriptPermissions).not.toHaveBeenCalled();
		expect(setScriptPermissionProfile).not.toHaveBeenCalled();
		session.dispose();
	});

	it('retains the conflict and snapshot when settings refresh fails, then clears after a full refresh', async () => {
		const initial = makeWorkspaceSnapshot();
		const reconciled = makeWorkspaceSnapshot({ policyRevision: '11' });
		const latest = makeWorkspaceSnapshot({ policyRevision: '12', masterEnabled: false });
		vi.mocked(getWorkspaceScriptPolicy)
			.mockResolvedValueOnce(initial)
			.mockResolvedValueOnce(reconciled)
			.mockResolvedValueOnce(latest);
		vi.mocked(setWorkspaceScriptPermissions).mockRejectedValueOnce(
			new ApiError(409, 'Workspace script policy changed', 'SCRIPT_POLICY_CHANGED'),
		);
		const settings = createRemoteSettingsHarness();
		const session = new PermissionsSettingsSession({ settings });
		session.initialize();
		await waitForSnapshot(session, '10');
		await expect(session.setLocalReads(true, initial)).rejects.toMatchObject({
			conflict: { kind: 'policy-changed', operation: 'local-reads' },
		});
		expect(session.conflict).toEqual({ kind: 'policy-changed', operation: 'local-reads' });
		expect(session.snapshot).toEqual(reconciled);
		vi.mocked(settings.refreshLatest).mockRejectedValueOnce(new Error('settings unavailable'));

		await session.refresh();

		expect(settings.refreshLatest).toHaveBeenCalledTimes(2);
		expect(getWorkspaceScriptPolicy).toHaveBeenCalledTimes(2);
		expect(session.conflict).toEqual({ kind: 'policy-changed', operation: 'local-reads' });
		expect(session.snapshot).toEqual(reconciled);
		expect(session.error).toEqual({
			kind: 'load-failed',
			operation: 'load',
			status: null,
			code: null,
		});
		await expect(session.saveCliDefaults(DEFAULT_CLI_DEFAULTS, initial)).rejects.toMatchObject({
			conflict: { kind: 'policy-changed', operation: 'local-reads' },
		});
		expect(setWorkspaceScriptPermissions).toHaveBeenCalledOnce();

		await session.refresh();

		expect(settings.refreshLatest).toHaveBeenCalledTimes(3);
		expect(getWorkspaceScriptPolicy).toHaveBeenCalledTimes(3);
		expect(session.conflict).toBeNull();
		expect(session.error).toBeNull();
		expect(session.snapshot).toEqual(latest);
		session.dispose();
	});

	it('retains the conflict when the workspace refresh fails after settings refresh', async () => {
		const initial = makeWorkspaceSnapshot();
		const reconciled = makeWorkspaceSnapshot({ policyRevision: '11' });
		const latest = makeWorkspaceSnapshot({
			policyRevision: '12',
			localScriptLimits: { allowWorkspaceReads: true },
		});
		vi.mocked(getWorkspaceScriptPolicy)
			.mockResolvedValueOnce(initial)
			.mockResolvedValueOnce(reconciled)
			.mockRejectedValueOnce(new Error('workspace unavailable'))
			.mockResolvedValueOnce(latest);
		vi.mocked(setWorkspaceScriptPermissions).mockRejectedValueOnce(new Error('connection reset'));
		const settings = createRemoteSettingsHarness();
		const session = new PermissionsSettingsSession({ settings });
		session.initialize();
		await waitForSnapshot(session, '10');
		await expect(session.setLocalReads(true, initial)).rejects.toMatchObject({
			conflict: { kind: 'outcome-unknown', operation: 'local-reads' },
		});
		expect(session.snapshot).toEqual(reconciled);
		expect(settings.refreshLatest).toHaveBeenCalledOnce();

		await session.refresh();

		expect(settings.refreshLatest).toHaveBeenCalledTimes(2);
		expect(getWorkspaceScriptPolicy).toHaveBeenCalledTimes(3);
		expect(session.conflict).toEqual({ kind: 'outcome-unknown', operation: 'local-reads' });
		expect(session.snapshot).toEqual(reconciled);
		expect(session.error?.kind).toBe('load-failed');
		expect(setWorkspaceScriptPermissions).toHaveBeenCalledOnce();

		await session.refresh();

		expect(settings.refreshLatest).toHaveBeenCalledTimes(3);
		expect(getWorkspaceScriptPolicy).toHaveBeenCalledTimes(4);
		expect(session.conflict).toBeNull();
		expect(session.snapshot).toEqual(latest);
		session.dispose();
	});

	it('retains the conflict when auth changes during a conflict refresh', async () => {
		const initial = makeWorkspaceSnapshot();
		vi.mocked(getWorkspaceScriptPolicy).mockResolvedValueOnce(initial);
		const settings = createRemoteSettingsHarness();
		const session = new PermissionsSettingsSession({ settings });
		session.initialize();
		await waitForSnapshot(session, '10');
		settings.setSnapshot(makeRemoteSettings(makeAgentCommands({ chatIdDiscovery: false }), 11));
		await expect(
			session.saveFeature({ chatIdDiscovery: true }, makeAgentCommands()),
		).rejects.toMatchObject({ conflict: { kind: 'feature-changed', operation: 'feature' } });
		const pending = Promise.withResolvers<RemoteSettingsSnapshot>();
		vi.mocked(settings.refreshLatest).mockReturnValueOnce(pending.promise);

		const refreshing = session.refresh();
		setAuthToken('synthetic-token-two');
		pending.resolve(makeRemoteSettings());
		await refreshing;

		expect(settings.refreshLatest).toHaveBeenCalledOnce();
		expect(getWorkspaceScriptPolicy).toHaveBeenCalledOnce();
		expect(session.conflict).toEqual({ kind: 'feature-changed', operation: 'feature' });
		expect(session.snapshot).toEqual(initial);
		expect(session.loading).toBe(false);
		session.dispose();
	});
});

describe('auth invalidation', () => {
	it('aborts reads and rejects pending writes on auth rejection, ignoring late replies', async () => {
		const initial = makeWorkspaceSnapshot();
		vi.mocked(getWorkspaceScriptPolicy).mockResolvedValueOnce(initial);
		const settings = createRemoteSettingsHarness();
		const session = new PermissionsSettingsSession({ settings });
		session.initialize();
		await waitForSnapshot(session, '10');
		const pending = Promise.withResolvers<WorkspaceScriptPolicySnapshot>();
		vi.mocked(setWorkspaceScriptPermissions).mockReturnValueOnce(pending.promise);

		const write = session.setLocalReads(true, initial);
		const queued = session.saveCliDefaults(DEFAULT_CLI_DEFAULTS, initial);
		const signal = vi.mocked(setWorkspaceScriptPermissions).mock.calls[0][1];
		notifyAuthRejection(AUTH_TOKEN, 'AUTH_SESSION_INVALID');

		expect(signal.aborted).toBe(true);
		await expect(write).rejects.toMatchObject({
			error: { kind: 'auth-invalidated', operation: 'local-reads', code: 'AUTH_SESSION_INVALID' },
		});
		await expect(queued).rejects.toMatchObject({
			error: { kind: 'auth-invalidated', operation: 'cli-defaults', code: 'AUTH_SESSION_INVALID' },
		});
		expect(session.snapshot).toBeNull();
		expect(session.error).toEqual({
			kind: 'auth-invalidated',
			operation: 'local-reads',
			status: null,
			code: 'AUTH_SESSION_INVALID',
		});
		expect(session.saving).toBe(false);
		pending.resolve({ ...initial, policyRevision: '11' });
		await Promise.resolve();
		expect(session.snapshot).toBeNull();
		expect(setWorkspaceScriptPermissions).toHaveBeenCalledOnce();
		session.dispose();
	});

	it('rejects a reply after the auth token changed', async () => {
		const initial = makeWorkspaceSnapshot();
		vi.mocked(getWorkspaceScriptPolicy).mockResolvedValueOnce(initial);
		const session = new PermissionsSettingsSession({ settings: createRemoteSettingsHarness() });
		session.initialize();
		await waitForSnapshot(session, '10');
		const pending = Promise.withResolvers<WorkspaceScriptPolicySnapshot>();
		vi.mocked(setWorkspaceScriptPermissions).mockReturnValueOnce(pending.promise);
		const write = session.setLocalReads(true, initial);
		setAuthToken('synthetic-token-two');
		pending.resolve({ ...initial, policyRevision: '11' });
		await expect(write).rejects.toMatchObject({
			error: { kind: 'auth-invalidated', operation: 'local-reads' },
		});
		expect(session.snapshot).toBeNull();
		expect(session.error?.kind).toBe('auth-invalidated');
		session.dispose();
	});

	it('rejects pending writes as disposed and aborts the active request', async () => {
		const initial = makeWorkspaceSnapshot();
		vi.mocked(getWorkspaceScriptPolicy).mockResolvedValueOnce(initial);
		const session = new PermissionsSettingsSession({ settings: createRemoteSettingsHarness() });
		session.initialize();
		await waitForSnapshot(session, '10');
		const pending = Promise.withResolvers<WorkspaceScriptPolicySnapshot>();
		vi.mocked(setWorkspaceScriptPermissions).mockReturnValueOnce(pending.promise);
		const write = session.setLocalReads(true, initial);
		const queued = session.saveCliDefaults(DEFAULT_CLI_DEFAULTS, initial);
		const signal = vi.mocked(setWorkspaceScriptPermissions).mock.calls[0][1];
		session.dispose();
		expect(signal.aborted).toBe(true);
		await expect(write).rejects.toMatchObject({
			error: { kind: 'disposed', operation: 'local-reads' },
		});
		await expect(queued).rejects.toMatchObject({
			error: { kind: 'disposed', operation: 'cli-defaults' },
		});
		expect(session.saving).toBe(false);
		expect(session.snapshot).toBeNull();
	});
});
