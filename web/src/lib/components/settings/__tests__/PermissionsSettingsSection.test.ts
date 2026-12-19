import { fireEvent, render, screen, waitFor, within } from '@testing-library/svelte';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { ApiError } from '$lib/api/client.js';
import {
	getExecutorScriptPolicy,
	getWorkspaceScriptPolicy,
	setExecutorScriptPermissions,
	setScriptPermissionProfile,
	setWorkspaceScriptPermissions,
} from '$lib/api/script-permissions';
import { getRemoteSettings, updateRemoteSettings } from '$lib/api/settings.js';
import {
	clearAuthToken,
	notifyAuthRejection,
	setAuthDispatchAvailable,
	setAuthToken,
} from '$lib/auth/session';
import { ExecutorsStore } from '$lib/executors/executors-store.svelte';
import { localExecutor, remoteExecutor } from '$lib/executors/__tests__/fixtures';
import { createAppShellStore } from '$lib/stores/app-shell.svelte';
import { RemoteSettingsStore } from '$lib/stores/remote-settings.svelte';
import { makeRemoteSettingsSnapshot } from '$lib/stores/__tests__/remote-settings-snapshot-fixture';
import type { ExecutorSnapshot } from '$shared/executors';
import { SCRIPT_PERMISSION_BUILT_INS } from '$shared/script-permission-parsing';
import {
	SCRIPT_PERMISSION_KEYS,
	type ExecutorScriptPolicySnapshot,
	type ScriptPermissionProfile,
	type ScriptProfileRules,
	type SetWorkspaceScriptPermissionsRequest,
	type WorkspaceScriptPolicySnapshot,
} from '$shared/script-permissions';
import PermissionsSettingsSectionTestHost from './PermissionsSettingsSectionTestHost.svelte';
import SettingsTestHost from './SettingsTestHost.svelte';

vi.mock('$lib/api/script-permissions', () => ({
	getWorkspaceScriptPolicy: vi.fn(),
	setWorkspaceScriptPermissions: vi.fn(),
	setScriptPermissionProfile: vi.fn(),
	getExecutorScriptPolicy: vi.fn(),
	setExecutorScriptPermissions: vi.fn(),
}));

vi.mock('$lib/api/settings.js', () => ({
	getRemoteSettings: vi.fn(),
	updateRemoteSettings: vi.fn(),
}));

const AUTH_TOKEN = 'synthetic-token-one';
const secondRemote = {
	...remoteExecutor,
	id: '33333333-3333-4333-8333-333333333333',
	label: 'Lab',
};

const ALL_DENY = Object.fromEntries(
	SCRIPT_PERMISSION_KEYS.map((key) => [key, 'deny']),
) as ScriptProfileRules;

const BUILT_INS: ScriptPermissionProfile[] = [
	{ id: 'read-only', name: 'Read-only', rules: { ...ALL_DENY } },
	{ id: 'user', name: 'User', rules: { ...ALL_DENY } },
	{ id: 'delegator', name: 'Delegator', rules: { ...ALL_DENY } },
	{ id: 'admin', name: 'Admin', rules: { ...ALL_DENY } },
];

function workspaceSnapshot(
	overrides: Partial<WorkspaceScriptPolicySnapshot> = {},
): WorkspaceScriptPolicySnapshot {
	return {
		masterEnabled: true,
		scriptPolicyConfigured: false,
		scriptsEnabled: false,
		scriptDefaults: { read_chat: 'deny' },
		localScriptLimits: { allowWorkspaceReads: false },
		cliDefaults: { scope: 'this-executor', rules: { chat_metadata: 'allow' } },
		policyRevision: '10',
		builtInProfiles: BUILT_INS.map((profile) => ({
			...profile,
			rules: { ...profile.rules },
		})),
		profiles: [],
		resolvedScriptDefaults: { ...SCRIPT_PERMISSION_BUILT_INS },
		...overrides,
	};
}

function executorSnapshot(
	executorId: string,
	allowWorkspaceReads: boolean,
	revision = 'executor-one',
): ExecutorScriptPolicySnapshot {
	return {
		executorId,
		policyRevision: revision,
		scriptLimits: { allowWorkspaceReads },
		cliPermissions: { mode: 'off' },
		effectiveCliPermissions: {
			scope: 'this-executor',
			allowsManagement: false,
			rules: {
				chat_metadata: 'deny',
				transcripts: 'deny',
				read_tickets: 'deny',
				write_tickets: 'deny',
				execution: 'deny',
				control: 'deny',
				read_schedules: 'deny',
				write_schedules: 'deny',
				provider_permissions: 'deny',
				maintenance: 'deny',
				workspace_read: 'deny',
			},
		},
		allowExecutorManagement: false,
	};
}

let serverSnapshot = workspaceSnapshot();
let remoteSnapshot = makeRemoteSettingsSnapshot();

function createExecutors(list: ExecutorSnapshot[] = [localExecutor, remoteExecutor]) {
	const store = new ExecutorsStore(async () => list);
	store.applySnapshot(list);
	return store;
}

function renderSection(
	options: {
		appShell?: ReturnType<typeof createAppShellStore>;
		executors?: ExecutorsStore;
	} = {},
) {
	const appShell = options.appShell ?? createAppShellStore();
	if (!appShell.showSettings) appShell.openSettings('permissions');
	const remoteSettings = new RemoteSettingsStore();
	remoteSettings.applySnapshot(remoteSnapshot);
	const executors = options.executors ?? createExecutors();
	render(PermissionsSettingsSectionTestHost, { appShell, remoteSettings, executors });
	return { appShell, remoteSettings, executors };
}

beforeEach(() => {
	vi.clearAllMocks();
	localStorage.clear();
	clearAuthToken();
	setAuthDispatchAvailable(true);
	setAuthToken(AUTH_TOKEN);
	serverSnapshot = workspaceSnapshot();
	remoteSnapshot = makeRemoteSettingsSnapshot();
	vi.mocked(getWorkspaceScriptPolicy).mockImplementation(async () => serverSnapshot);
	vi.mocked(getRemoteSettings).mockImplementation(async () => remoteSnapshot);
	vi.mocked(updateRemoteSettings).mockImplementation(async (patch) => {
		remoteSnapshot = makeRemoteSettingsSnapshot({
			version: remoteSnapshot.version + 1,
			features: {
				...remoteSnapshot.features,
				agentCommands: {
					...remoteSnapshot.features.agentCommands,
					...(patch.features?.agentCommands ?? {}),
				},
			},
		});
		return { success: true, settings: remoteSnapshot };
	});
	vi.mocked(setWorkspaceScriptPermissions).mockImplementation(
		async (request: SetWorkspaceScriptPermissionsRequest) =>
			workspaceSnapshot({
				policyRevision: String(Number(request.policyRevision) + 1),
				scriptsEnabled: request.scriptsEnabled,
				scriptDefaults: { ...request.scriptDefaults },
				localScriptLimits: request.localScriptLimits,
				cliDefaults: { scope: request.cliDefaults.scope, rules: { ...request.cliDefaults.rules } },
				scriptPolicyConfigured: true,
			}),
	);
	vi.mocked(setScriptPermissionProfile).mockResolvedValue(workspaceSnapshot());
	vi.mocked(getExecutorScriptPolicy).mockImplementation(async (executorId) =>
		executorSnapshot(executorId, true),
	);
	vi.mocked(setExecutorScriptPermissions).mockImplementation(async (executorId, request) => ({
		...executorSnapshot(executorId, request.scriptLimits.allowWorkspaceReads),
		...request,
		executorId,
	}));
});

describe('PermissionsSettingsSection', () => {
	it('refreshes inherited grants and requires new consent after defaults drift during save', async () => {
		const reviewed = { scope: 'this-executor', rules: {} } as const;
		serverSnapshot = workspaceSnapshot({ cliDefaults: reviewed });
		const pending = Promise.withResolvers<ExecutorScriptPolicySnapshot>();
		vi.mocked(setExecutorScriptPermissions).mockReturnValueOnce(pending.promise);
		renderSection();
		const mode = await screen.findByRole<HTMLSelectElement>('combobox', {
			name: 'CLI access for Worker',
		});
		await fireEvent.change(mode, { target: { value: 'global' } });
		const save = () => fireEvent.click(screen.getByRole('button', { name: 'Save Worker' }));
		await save();
		expect(vi.mocked(setExecutorScriptPermissions).mock.calls[0][1].reviewedCliDefaults).toEqual(reviewed);
		serverSnapshot = workspaceSnapshot({
			policyRevision: '11',
			cliDefaults: { scope: 'all-executors', rules: { execution: 'allow' } },
		});
		pending.reject(new ApiError(409, 'Defaults changed', 'SCRIPT_POLICY_CHANGED'));
		const accept = await screen.findByRole<HTMLButtonElement>('button', {
			name: 'Accept updated policy',
		});
		await waitFor(() => expect(accept.disabled).toBe(false));
		expect(getWorkspaceScriptPolicy).toHaveBeenCalledTimes(2);
		expect(getExecutorScriptPolicy).toHaveBeenCalledTimes(2);
		await fireEvent.click(accept);
		expect(mode.value).toBe('global');
		await save();
		expect(screen.getByText('Allows Start and resume through garcon-cli.')).toBeTruthy();
		expect(setExecutorScriptPermissions).toHaveBeenCalledOnce();
		await fireEvent.click(screen.getByRole('button', { name: 'Save and widen access' }));
		expect(vi.mocked(setExecutorScriptPermissions).mock.calls[1][1].reviewedCliDefaults).toEqual(
			serverSnapshot.cliDefaults,
		);
	});

	it('loads the workspace once and reports blocked hosts separately from unknown policies', async () => {
		serverSnapshot = workspaceSnapshot({
			localScriptLimits: { allowWorkspaceReads: false },
		});
		vi.mocked(getExecutorScriptPolicy).mockImplementation(async (executorId) => {
			if (executorId === remoteExecutor.id) {
				return executorSnapshot(executorId, false);
			}
			throw new Error('Policy unavailable');
		});
		const executors = createExecutors([
			localExecutor,
			{ ...remoteExecutor, availability: 'offline' },
			secondRemote,
		]);
		renderSection({ executors });
		expect(await screen.findByRole('heading', { name: 'Script permissions' })).toBeTruthy();
		expect(await screen.findByRole('heading', { name: 'Executor permissions' })).toBeTruthy();
		expect(await screen.findByRole('heading', { name: 'Remote CLI defaults' })).toBeTruthy();
		expect(getWorkspaceScriptPolicy).toHaveBeenCalledOnce();
		const navigation = screen.getByRole('navigation', { name: 'Permission settings sections' });
		for (const name of ['Script permissions', 'Executor permissions', 'Remote CLI defaults']) {
			expect(within(navigation).getByRole('link', { name })).toBeTruthy();
		}
		expect(
			await screen.findByText('2 hosts block workspace reads even when a rule allows them.'),
		).toBeTruthy();
		expect(await screen.findByText('Workspace read access is unknown for 1 host.')).toBeTruthy();
		expect(screen.getByRole('button', { name: 'Review Local' })).toBeTruthy();
		expect(screen.getByRole('button', { name: 'Review Worker' })).toBeTruthy();
		expect(screen.getByRole('button', { name: 'Review executors' })).toBeTruthy();
		expect(screen.getByRole('status').textContent?.trim()).toBe('');
	});

	it('scrolls the existing content pane and focuses the section heading from sticky links', async () => {
		renderSection();
		const link = await screen.findByRole('link', { name: 'Executor permissions' });
		const pane = document.querySelector<HTMLElement>('[data-test-scroll-pane]');
		if (!pane) throw new Error('Missing scroll pane');
		const scrollTo = vi.fn();
		pane.scrollTo = scrollTo;
		const region = screen.getByRole('region', { name: 'Executor permissions' });
		const heading = within(region).getByRole('heading', { name: 'Executor permissions' });
		const nav = screen.getByRole('navigation', { name: 'Permission settings sections' });
		nav.getBoundingClientRect = () => new DOMRect(0, 24, 390, 104);
		heading.getBoundingClientRect = () => new DOMRect(0, 500, 200, 24);
		pane.scrollTop = 40;
		await fireEvent.click(link);
		expect(document.activeElement).toBe(heading);
		expect(scrollTo).toHaveBeenCalledWith({ top: 404, behavior: 'auto' });
		expect(link.getAttribute('aria-current')).toBe('location');
	});

	it('consumes one-shot targets for master controls, rules and executor rows including repeats', async () => {
		const appShell = createAppShellStore();
		appShell.openSettings('permissions', { section: 'scripts' });
		renderSection({ appShell });
		await waitFor(() =>
			expect(document.activeElement?.hasAttribute('data-permission-master')).toBe(true),
		);
		expect(appShell.permissionTarget).toBeNull();
		const pane = document.querySelector<HTMLElement>('[data-test-scroll-pane]');
		if (!pane) throw new Error('Missing scroll pane');
		const scrollTo = vi.fn();
		pane.scrollTo = scrollTo;
		document.activeElement?.dispatchEvent(new Event('blur'));
		appShell.openSettings('permissions', { section: 'scripts' });
		await waitFor(() =>
			expect(document.activeElement?.hasAttribute('data-permission-master')).toBe(true),
		);
		expect(scrollTo).toHaveBeenCalled();
		expect(appShell.permissionTarget).toBeNull();

		appShell.openSettings('permissions', { section: 'scripts', ruleKey: 'list_chats' });
		await waitFor(() => {
			expect(document.activeElement).toBe(
				document.querySelector('[data-permission-installed] [data-profile-rule="list_chats"]'),
			);
			expect(appShell.permissionTarget).toBeNull();
		});
		document.activeElement?.dispatchEvent(new Event('blur'));
		appShell.openSettings('permissions', { section: 'scripts', ruleKey: 'list_chats' });
		await waitFor(() => {
			expect(document.activeElement).toBe(
				document.querySelector('[data-permission-installed] [data-profile-rule="list_chats"]'),
			);
			expect(appShell.permissionTarget).toBeNull();
		});

		appShell.openSettings('permissions', { section: 'executors', executorId: 'local' });
		await waitFor(() =>
			expect(document.activeElement?.getAttribute('data-permission-executor')).toBe('local'),
		);
		expect(appShell.permissionTarget).toBeNull();
		document.activeElement?.dispatchEvent(new Event('blur'));
		appShell.openSettings('permissions', {
			section: 'executors',
			executorId: remoteExecutor.id,
		});
		await waitFor(() =>
			expect(document.activeElement?.getAttribute('data-permission-executor')).toBe(
				remoteExecutor.id,
			),
		);
		expect(appShell.permissionTarget).toBeNull();
	});

	it('prefers the active rule editor over the applied rules', async () => {
		const appShell = createAppShellStore();
		appShell.openSettings('permissions');
		renderSection({ appShell });
		await fireEvent.click(await screen.findByRole('button', { name: 'New profile' }));
		appShell.openSettings('permissions', { section: 'scripts', ruleKey: 'read_chat' });
		await waitFor(() => {
			expect(appShell.permissionTarget).toBeNull();
			expect(document.activeElement).toBe(
				document.querySelector('[data-rule="read_chat"] input[value="deny"]'),
			);
		});
	});

	it('rejects an older target and clears queued focus on an owner change', async () => {
		const pending = Promise.withResolvers<WorkspaceScriptPolicySnapshot>();
		vi.mocked(getWorkspaceScriptPolicy).mockReturnValueOnce(pending.promise);
		const appShell = createAppShellStore();
		appShell.openSettings('permissions', { section: 'scripts' });
		renderSection({ appShell });
		appShell.openSettings('permissions', { section: 'scripts', ruleKey: 'read_chat' });
		pending.resolve(serverSnapshot);
		await waitFor(() =>
			expect(document.activeElement?.getAttribute('data-profile-rule')).toBe('read_chat'),
		);
		expect(appShell.permissionTarget).toBeNull();

		const secondPending = Promise.withResolvers<WorkspaceScriptPolicySnapshot>();
		vi.mocked(getWorkspaceScriptPolicy).mockReturnValueOnce(secondPending.promise);
		appShell.openSettings('permissions', { section: 'scripts' });
		notifyAuthRejection(AUTH_TOKEN, 'AUTH_SESSION_INVALID');
		expect(appShell.permissionTarget).toBeNull();
		secondPending.resolve(serverSnapshot);
		await Promise.resolve();
		expect(document.activeElement?.hasAttribute('data-permission-master')).toBe(false);
		expect(await screen.findByRole('alert')).toBeTruthy();
	});

	it.each(['published', 'detached', 'retry conflict'])(
		'retains edits until Review confirms a create after a lost reply and failed refresh (%s)',
		async (scenario) => {
			renderSection();
			await fireEvent.click(await screen.findByRole('button', { name: 'New profile' }));
			const name = screen.getByLabelText<HTMLInputElement>('Profile name');
			const save = screen.getByRole<HTMLButtonElement>('button', { name: 'Save profile' });
			await fireEvent.input(name, { target: { value: 'Original' } });
			vi.mocked(setScriptPermissionProfile).mockImplementationOnce(async ({ change }) => {
				if (change.kind !== 'create') throw new Error('expected create');
				if (scenario === 'published') {
					serverSnapshot = workspaceSnapshot({ policyRevision: '11', profiles: [change.profile] });
				}
				vi.mocked(getWorkspaceScriptPolicy).mockRejectedValueOnce(new Error('Read failed'));
				throw new Error('Reply lost');
			});
			await fireEvent.click(save);
			const review = await screen.findByRole<HTMLButtonElement>('button', { name: 'Review' });
			const original = vi.mocked(setScriptPermissionProfile).mock.calls[0]![0].change;
			if (original.kind !== 'create') throw new Error('expected create');
			await waitFor(() => expect(name.disabled).toBe(false));
			await fireEvent.input(name, { target: { value: 'Revised' } });
			expect(save.disabled).toBe(true);
			await fireEvent.click(save);
			await fireEvent.keyDown(name, { key: 'Enter' });
			await fireEvent.submit(name.form!);
			expect(setScriptPermissionProfile).toHaveBeenCalledOnce();
			if (scenario === 'detached') {
				vi.mocked(getWorkspaceScriptPolicy).mockRejectedValueOnce(
					new ApiError(503, 'Write pending'),
				);
				await fireEvent.click(review);
				await waitFor(() => expect(getWorkspaceScriptPolicy).toHaveBeenCalledTimes(3));
				await waitFor(() => expect(review.disabled).toBe(false));
				expect(name.value).toBe('Revised');
				expect(save.disabled).toBe(true);
				await fireEvent.submit(name.form!);
				expect(setScriptPermissionProfile).toHaveBeenCalledOnce();
			}
			if (scenario === 'retry conflict') {
				await fireEvent.click(review);
				await waitFor(() => expect(save.disabled).toBe(false));
				serverSnapshot = workspaceSnapshot({ policyRevision: '11', profiles: [original.profile] });
				vi.mocked(setScriptPermissionProfile).mockRejectedValueOnce(
					new ApiError(409, 'Conflict', 'SCRIPT_POLICY_CHANGED', undefined, true),
				);
				await fireEvent.click(save);
				await screen.findByRole('button', { name: 'Review' });
				expect(save.disabled).toBe(true);
			}
			serverSnapshot = workspaceSnapshot({ policyRevision: '11', profiles: [original.profile] });
			const attempts = scenario === 'retry conflict' ? 2 : 1;
			await fireEvent.click(screen.getByRole('button', { name: 'Review' }));
			await waitFor(() => expect(save.disabled).toBe(false));
			expect(name.value).toBe('Revised');
			expect(setScriptPermissionProfile).toHaveBeenCalledTimes(attempts);
			await fireEvent.click(save);
			await waitFor(() => expect(setScriptPermissionProfile).toHaveBeenCalledTimes(attempts + 1));
			expect(vi.mocked(setScriptPermissionProfile).mock.calls[attempts]![0]).toEqual({
				policyRevision: '11',
				change: { kind: 'update', profile: { ...serverSnapshot.profiles[0], name: 'Revised' } },
			});
		},
	);

	it.each(['confirmed', 'uncertain', 'conflict'])(
		'waits for workspace CLI defaults before reviewing a Global worker grant (%s)',
		async (outcome) => {
			serverSnapshot = workspaceSnapshot({ cliDefaults: { scope: 'this-executor', rules: {} } });
			const reply = Promise.withResolvers<WorkspaceScriptPolicySnapshot>();
			vi.mocked(setWorkspaceScriptPermissions).mockImplementationOnce((request) => {
				serverSnapshot = workspaceSnapshot({
					policyRevision: '11',
					cliDefaults: request.cliDefaults,
				});
				return reply.promise;
			});
			renderSection();
			const mode = await screen.findByRole('combobox', { name: 'CLI access for Worker' });
			await fireEvent.change(mode, { target: { value: 'global' } });
			const defaults = within(screen.getByRole('region', { name: 'Remote CLI defaults' }));
			await fireEvent.click(defaults.getByRole('button', { name: 'Edit 11 rules' }));
			await fireEvent.click(defaults.getByText('Execution (3)'));
			const execution = defaults.getByRole('group', { name: 'Start and resume' });
			await fireEvent.click(within(execution).getByRole('radio', { name: 'Allow' }));
			await fireEvent.click(defaults.getByRole('button', { name: 'Save CLI defaults' }));
			await waitFor(() => expect(serverSnapshot.cliDefaults.rules.execution).toBe('allow'));
			const save = screen.getByRole<HTMLButtonElement>('button', { name: 'Save Worker' });
			expect(save.disabled).toBe(true);
			await fireEvent.click(save);
			expect(setExecutorScriptPermissions).not.toHaveBeenCalled();
			if (outcome === 'confirmed') {
				reply.resolve(serverSnapshot);
			} else {
				reply.reject(
					outcome === 'conflict'
						? new ApiError(409, 'Conflict', 'SCRIPT_POLICY_CHANGED', undefined, true)
						: new Error('Response lost'),
				);
				const review = await screen.findByRole('button', { name: 'Review' });
				expect(save.disabled).toBe(true);
				await fireEvent.click(save);
				expect(setExecutorScriptPermissions).not.toHaveBeenCalled();
				await fireEvent.click(review);
			}
			await waitFor(() => expect(save.disabled).toBe(false));
			await fireEvent.click(save);
			expect(screen.getByText('Allows Start and resume through garcon-cli.')).toBeTruthy();
			expect(setExecutorScriptPermissions).not.toHaveBeenCalled();
			await fireEvent.click(screen.getByRole('button', { name: 'Save and widen access' }));
			await waitFor(() => expect(setExecutorScriptPermissions).toHaveBeenCalledOnce());
			expect(vi.mocked(setExecutorScriptPermissions).mock.calls[0][1].cliPermissions).toEqual({
				mode: 'global',
			});
		},
	);

	it('keeps the CLI draft after a conflict, requires review and saves against the refreshed base', async () => {
		const initial = workspaceSnapshot();
		serverSnapshot = initial;
		renderSection();
		const scope = (await screen.findByRole('combobox', {
			name: 'Execution scope',
		})) as HTMLSelectElement;
		await fireEvent.change(scope, { target: { value: 'all-executors' } });
		const updated = workspaceSnapshot({ policyRevision: '11' });
		serverSnapshot = updated;
		vi.mocked(setWorkspaceScriptPermissions).mockRejectedValueOnce(
			new ApiError(409, 'Conflict', 'SCRIPT_POLICY_CHANGED', undefined, true),
		);
		await fireEvent.click(screen.getByRole('button', { name: 'Save CLI defaults' }));
		expect(
			await screen.findByText(
				'Workspace permission settings changed. Review the latest settings before saving again.',
			),
		).toBeTruthy();
		expect(
			(screen.getByRole('combobox', { name: 'Execution scope' }) as HTMLSelectElement).value,
		).toBe('all-executors');
		expect((await screen.findByRole('alert')).textContent).toContain(
			'Could not save permission settings.',
		);
		const review = screen.getByRole('button', { name: 'Review' });
		await fireEvent.click(review);
		await waitFor(() => expect(screen.queryByRole('button', { name: 'Review' })).toBeNull());
		expect(
			(screen.getByRole('combobox', { name: 'Execution scope' }) as HTMLSelectElement).value,
		).toBe('all-executors');
		await fireEvent.click(screen.getByRole('button', { name: 'Save CLI defaults' }));
		await waitFor(() => expect(setWorkspaceScriptPermissions).toHaveBeenCalledTimes(2));
		expect(setWorkspaceScriptPermissions).toHaveBeenLastCalledWith(
			{
				policyRevision: '11',
				scriptsEnabled: false,
				scriptDefaults: { read_chat: 'deny' },
				localScriptLimits: { allowWorkspaceReads: false },
				cliDefaults: { scope: 'all-executors', rules: { chat_metadata: 'allow' } },
			},
			expect.any(AbortSignal),
		);
		expect(await screen.findByText('Permission settings saved.')).toBeTruthy();
	});

	it('guards dirty drafts on unload and clears the guard after cancel', async () => {
		renderSection();
		const scope = (await screen.findByRole('combobox', {
			name: 'Execution scope',
		})) as HTMLSelectElement;
		const unload = () => {
			const event = new Event('beforeunload', { cancelable: true });
			window.dispatchEvent(event);
			return event.defaultPrevented;
		};
		expect(unload()).toBe(false);
		await fireEvent.change(scope, { target: { value: 'all-executors' } });
		await waitFor(() => expect(unload()).toBe(true));
		await fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));
		await waitFor(() => expect(unload()).toBe(false));
	});

	it('focuses the blocked executor row from the callout', async () => {
		vi.mocked(getExecutorScriptPolicy).mockResolvedValueOnce(
			executorSnapshot(remoteExecutor.id, false),
		);
		renderSection();
		const review = await screen.findByRole('button', { name: 'Review Worker' });
		await fireEvent.click(review);
		expect(document.activeElement?.getAttribute('data-permission-executor')).toBe(
			remoteExecutor.id,
		);
	});
});

function renderSettings() {
	const appShell = createAppShellStore();
	appShell.openSettings('permissions');
	const remoteSettings = new RemoteSettingsStore();
	remoteSettings.applySnapshot(remoteSnapshot);
	const executors = createExecutors();
	render(SettingsTestHost, { appShell, remoteSettings, executorStore: executors });
	return { appShell, remoteSettings, executors };
}

async function makeDirtyDraft(): Promise<HTMLSelectElement> {
	const scope = (await screen.findByRole('combobox', {
		name: 'Execution scope',
	})) as HTMLSelectElement;
	await fireEvent.change(scope, { target: { value: 'all-executors' } });
	return scope;
}

describe('PermissionsSettingsSection discard confirmation', () => {
	it('leaves clean close and tab navigation unguarded', async () => {
		const { appShell } = renderSettings();
		await screen.findByRole('heading', { name: 'Script permissions' });
		await fireEvent.click(screen.getByRole('tab', { name: 'General' }));
		expect(appShell.settingsTab).toBe('general');
		expect(
			screen.queryByRole('dialog', { name: 'Discard unsaved permission changes?' }),
		).toBeNull();
		await fireEvent.click(screen.getByRole('tab', { name: 'Permissions' }));
		await screen.findByRole('heading', { name: 'Script permissions' });
		appShell.openSnippets();
		expect(appShell.showSettings).toBe(false);
		expect(appShell.showSnippets).toBe(true);
		expect(
			screen.queryByRole('dialog', { name: 'Discard unsaved permission changes?' }),
		).toBeNull();
	});

	it('confirms close, keeps edits on cancel and discards only on confirmation', async () => {
		const { appShell } = renderSettings();
		const scope = await makeDirtyDraft();
		scope.focus();
		await fireEvent.click(screen.getByRole('button', { name: 'Close' }));
		const dialog = await screen.findByRole('dialog', {
			name: 'Discard unsaved permission changes?',
		});
		expect(appShell.showSettings).toBe(true);
		expect(appShell.settingsTab).toBe('permissions');
		expect(within(dialog).getByText('Your unsaved permission edits will be lost.')).toBeTruthy();
		const cancel = within(dialog).getByRole('button', { name: 'Cancel' });
		await waitFor(() => expect(document.activeElement).toBe(cancel));
		await fireEvent.click(cancel);
		await waitFor(() =>
			expect(
				screen.queryByRole('dialog', { name: 'Discard unsaved permission changes?' }),
			).toBeNull(),
		);
		expect(appShell.showSettings).toBe(true);
		expect(
			(screen.getByRole('combobox', { name: 'Execution scope' }) as HTMLSelectElement).value,
		).toBe('all-executors');
		expect(document.activeElement).toBe(scope);

		appShell.closeSettings();
		const confirmed = await screen.findByRole('dialog', {
			name: 'Discard unsaved permission changes?',
		});
		await fireEvent.click(within(confirmed).getByRole('button', { name: 'Discard changes' }));
		await waitFor(() => expect(appShell.showSettings).toBe(false));
		expect(setWorkspaceScriptPermissions).not.toHaveBeenCalled();
	});

	it('confirms tab navigation and preserves the current tab on cancel', async () => {
		const { appShell } = renderSettings();
		const scope = await makeDirtyDraft();
		scope.focus();
		await fireEvent.click(screen.getByRole('tab', { name: 'General' }));
		const dialog = await screen.findByRole('dialog', {
			name: 'Discard unsaved permission changes?',
		});
		expect(appShell.settingsTab).toBe('permissions');
		expect(
			(screen.getByRole('combobox', { name: 'Execution scope' }) as HTMLSelectElement).value,
		).toBe('all-executors');
		await fireEvent.click(within(dialog).getByRole('button', { name: 'Cancel' }));
		await waitFor(() =>
			expect(
				screen.queryByRole('dialog', { name: 'Discard unsaved permission changes?' }),
			).toBeNull(),
		);
		expect(appShell.settingsTab).toBe('permissions');
		expect(screen.getByRole('tab', { name: 'Permissions' }).getAttribute('aria-selected')).toBe(
			'true',
		);
		expect(document.activeElement).toBe(scope);

		await fireEvent.click(screen.getByRole('tab', { name: 'General' }));
		const confirmed = await screen.findByRole('dialog', {
			name: 'Discard unsaved permission changes?',
		});
		await fireEvent.click(within(confirmed).getByRole('button', { name: 'Discard changes' }));
		await waitFor(() => expect(appShell.settingsTab).toBe('general'));
		expect(setWorkspaceScriptPermissions).not.toHaveBeenCalled();
	});

	it('guards search result navigation while same-section targets keep edits', async () => {
		const { appShell } = renderSettings();
		const scope = await makeDirtyDraft();
		const input = screen.getByRole('searchbox', { name: 'Search settings' }) as HTMLInputElement;
		await fireEvent.input(input, { target: { value: 'commit model' } });
		const result = screen.getByRole('button', { name: 'Commit message model Automation' });
		result.focus();
		await fireEvent.click(result);
		const dialog = await screen.findByRole('dialog', {
			name: 'Discard unsaved permission changes?',
		});
		expect(appShell.settingsTab).toBe('permissions');
		expect(input.value).toBe('commit model');
		await fireEvent.click(within(dialog).getByRole('button', { name: 'Cancel' }));
		await waitFor(() =>
			expect(
				screen.queryByRole('dialog', { name: 'Discard unsaved permission changes?' }),
			).toBeNull(),
		);
		expect(input.value).toBe('commit model');
		expect(document.activeElement).toBe(result);

		await fireEvent.input(input, { target: { value: 'list chats' } });
		await fireEvent.click(screen.getByRole('button', { name: 'List chats Permissions' }));
		await waitFor(() => expect(appShell.permissionTarget).toBeNull());
		expect(
			screen.queryByRole('dialog', { name: 'Discard unsaved permission changes?' }),
		).toBeNull();
		expect(scope.value).toBe('all-executors');

		await fireEvent.input(input, { target: { value: 'commit model' } });
		await fireEvent.click(screen.getByRole('button', { name: 'Commit message model Automation' }));
		const confirmed = await screen.findByRole('dialog', {
			name: 'Discard unsaved permission changes?',
		});
		await fireEvent.click(within(confirmed).getByRole('button', { name: 'Discard changes' }));
		await waitFor(() => expect(appShell.settingsTab).toBe('automation'));
		expect(
			(screen.getByRole('searchbox', { name: 'Search settings' }) as HTMLInputElement).value,
		).toBe('');
		expect(setWorkspaceScriptPermissions).not.toHaveBeenCalled();
	});

	it('guards ordinary in-app navigation away and lets confirmed navigation proceed', async () => {
		const { appShell } = renderSettings();
		const scope = await makeDirtyDraft();
		scope.focus();
		appShell.openSnippets();
		const dialog = await screen.findByRole('dialog', {
			name: 'Discard unsaved permission changes?',
		});
		expect(appShell.showSettings).toBe(true);
		expect(appShell.showSnippets).toBe(false);
		expect(scope.value).toBe('all-executors');
		await fireEvent.click(within(dialog).getByRole('button', { name: 'Cancel' }));
		await waitFor(() =>
			expect(
				screen.queryByRole('dialog', { name: 'Discard unsaved permission changes?' }),
			).toBeNull(),
		);
		expect(appShell.showSettings).toBe(true);
		expect(appShell.showSnippets).toBe(false);
		expect(document.activeElement).toBe(scope);

		appShell.openSnippets();
		const confirmed = await screen.findByRole('dialog', {
			name: 'Discard unsaved permission changes?',
		});
		await fireEvent.click(within(confirmed).getByRole('button', { name: 'Discard changes' }));
		await waitFor(() => expect(appShell.showSnippets).toBe(true));
		expect(appShell.showSettings).toBe(false);
		expect(setWorkspaceScriptPermissions).not.toHaveBeenCalled();
	});

	it('dismisses the guard when auth is lost and allows the close to proceed', async () => {
		const { appShell } = renderSettings();
		await makeDirtyDraft();
		appShell.closeSettings();
		await screen.findByRole('dialog', { name: 'Discard unsaved permission changes?' });
		notifyAuthRejection(AUTH_TOKEN, 'AUTH_SESSION_INVALID');
		await waitFor(() =>
			expect(
				screen.queryByRole('dialog', { name: 'Discard unsaved permission changes?' }),
			).toBeNull(),
		);
		await waitFor(() => expect(appShell.permissionsDraftDirty).toBe(false));
		appShell.closeSettings();
		expect(appShell.showSettings).toBe(false);
	});
});
