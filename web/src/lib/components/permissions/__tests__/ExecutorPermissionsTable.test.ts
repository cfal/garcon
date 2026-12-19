import { fireEvent, render, waitFor, within } from '@testing-library/svelte';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { ApiError } from '$lib/api/client.js';
import { ExecutorsStore } from '$lib/executors/executors-store.svelte.js';
import { localExecutor, remoteExecutor } from '$lib/executors/__tests__/fixtures';
import { SCRIPT_PERMISSION_BUILT_INS } from '$shared/script-permission-parsing';
import type { ExecutorSnapshot } from '$shared/executors';
import {
	CLI_PERMISSION_KEYS,
	SCRIPT_PERMISSION_KEYS,
	type CliPermissions,
	type EffectiveCliPermissions,
	type ExecutorScriptPolicySnapshot,
	type ScriptPermissionProfile,
	type ScriptProfileRules,
	type SetExecutorScriptPermissionsRequest,
	type WorkspaceScriptPolicySnapshot,
} from '$shared/script-permissions';
import {
	ExecutorPermissionsSession,
	type ExecutorPermissionsAuth,
	type ExecutorPermissionsTransport,
} from '../executor-permissions-session.svelte.js';
import ExecutorPermissionsTable from '../ExecutorPermissionsTable.svelte';

const remoteId = remoteExecutor.id;
const secondRemoteId = '33333333-3333-4333-8333-333333333333';
const labExecutor = { ...remoteExecutor, id: secondRemoteId, label: 'Lab' } satisfies ExecutorSnapshot;
const sessions: ExecutorPermissionsSession[] = [];

const ALL_DENY_SCRIPT = Object.fromEntries(
	SCRIPT_PERMISSION_KEYS.map((key) => [key, 'deny']),
) as ScriptProfileRules;
const ALL_ALLOW_CLI = Object.fromEntries(
	CLI_PERMISSION_KEYS.map((key) => [key, 'allow']),
) as NonNullable<Extract<CliPermissions, { mode: 'custom' }>['rules']>;

const builtInProfiles: ScriptPermissionProfile[] = [
	{ id: 'read-only', name: 'Read-only', rules: { ...ALL_DENY_SCRIPT } },
	{ id: 'user', name: 'User', rules: { ...ALL_DENY_SCRIPT } },
	{ id: 'delegator', name: 'Delegator', rules: { ...ALL_DENY_SCRIPT } },
	{ id: 'admin', name: 'Admin', rules: { ...ALL_DENY_SCRIPT } },
];

function workspaceSnapshot(
	overrides: Partial<WorkspaceScriptPolicySnapshot> = {},
): WorkspaceScriptPolicySnapshot {
	return {
		masterEnabled: true,
		scriptPolicyConfigured: true,
		scriptsEnabled: true,
		scriptDefaults: {},
		localScriptLimits: { allowWorkspaceReads: false },
		cliDefaults: { scope: 'this-executor', rules: {} },
		policyRevision: 'workspace-1',
		builtInProfiles,
		profiles: [],
		resolvedScriptDefaults: { ...SCRIPT_PERMISSION_BUILT_INS },
		...overrides,
	};
}

function effectiveCli(rules: Partial<Record<(typeof CLI_PERMISSION_KEYS)[number], 'allow' | 'deny'>> = {}): EffectiveCliPermissions {
	return {
		scope: 'this-executor',
		allowsManagement: false,
		rules: Object.fromEntries(
			CLI_PERMISSION_KEYS.map((key) => [key, rules[key] ?? 'deny']),
		) as EffectiveCliPermissions['rules'],
	};
}

function executorPolicy(
	executorId: string,
	overrides: Partial<ExecutorScriptPolicySnapshot> = {},
): ExecutorScriptPolicySnapshot {
	return {
		executorId,
		scriptLimits: { allowWorkspaceReads: false },
		cliPermissions: { mode: 'off' },
		effectiveCliPermissions: effectiveCli(),
		allowExecutorManagement: false,
		policyRevision: 'executor-1',
		...overrides,
	};
}

function savedPolicy(
	executorId: string,
	request: SetExecutorScriptPermissionsRequest,
	revision = 'executor-2',
): ExecutorScriptPolicySnapshot {
	return executorPolicy(executorId, {
		policyRevision: revision,
		scriptLimits: request.scriptLimits,
		cliPermissions: request.cliPermissions,
		allowExecutorManagement: request.allowExecutorManagement,
	});
}

interface SetupOptions {
	executors?: ExecutorSnapshot[];
	workspace?: WorkspaceScriptPolicySnapshot;
	read?: (executorId: string, signal: AbortSignal) => Promise<ExecutorScriptPolicySnapshot>;
	write?: (
		executorId: string,
		request: SetExecutorScriptPermissionsRequest,
		signal: AbortSignal,
	) => Promise<ExecutorScriptPolicySnapshot>;
	onSaveLocal?: (base: WorkspaceScriptPolicySnapshot, enabled: boolean) => Promise<void>;
	localReady?: boolean;
	disabled?: boolean;
}

function setup(options: SetupOptions = {}) {
	const executors = new ExecutorsStore();
	executors.applySnapshot(options.executors ?? [localExecutor, remoteExecutor]);
	const read = vi.fn<ExecutorPermissionsTransport['read']>(
		options.read ?? (async (executorId) => executorPolicy(executorId)),
	);
	const write = vi.fn<ExecutorPermissionsTransport['write']>(
		options.write ??
			(async (executorId, request) => savedPolicy(executorId, request)),
	);
	const auth: ExecutorPermissionsAuth = { token: () => 'token-a', canDispatch: () => true };
	const session = new ExecutorPermissionsSession({
		executors,
		transport: { read, write },
		auth,
	});
	sessions.push(session);
	const onSaveLocal = vi.fn<(base: WorkspaceScriptPolicySnapshot, enabled: boolean) => Promise<void>>(
		options.onSaveLocal ?? (async () => undefined),
	);
	const onDirty = vi.fn<(dirty: boolean) => void>();
	const workspace = options.workspace ?? workspaceSnapshot();
	const view = render(ExecutorPermissionsTable, {
		session,
		snapshot: workspace,
		localReady: options.localReady ?? true,
		disabled: options.disabled ?? false,
		onSaveLocal,
		onDirty,
	});
	return { ...view, session, executors, read, write, onSaveLocal, onDirty, workspace };
}

function rowFor(executorId: string): HTMLElement {
	const row = document.querySelector<HTMLElement>(
		`[data-permission-executor="${executorId}"]`,
	);
	if (!row) throw new Error(`Missing executor row ${executorId}`);
	return row;
}

function panelFor(element: HTMLElement, role: 'status' | 'alert' | 'group'): HTMLElement {
	const panel = element.closest<HTMLElement>(`[role="${role}"]`);
	if (!panel) throw new Error(`Missing ${role} panel`);
	return panel;
}

async function expandRuleGroup(
	container: HTMLElement,
	label: string,
	count: number,
): Promise<HTMLElement> {
	const summary = within(container).getByText(`${label} (${count})`).closest('summary');
	if (!summary) throw new Error(`Missing rule group ${label}`);
	const details = summary.parentElement as HTMLElement;
	if (!(details as HTMLDetailsElement).open) await fireEvent.click(summary);
	return details;
}

function ruleGroup(container: HTMLElement, label: string): HTMLElement {
	return within(container).getByRole('group', { name: label });
}

function radio(
	container: HTMLElement,
	label: string,
	value: string,
): HTMLInputElement {
	return within(ruleGroup(container, label)).getByRole<HTMLInputElement>('radio', {
		name: value,
	});
}

beforeEach(() => {
	vi.clearAllMocks();
});

afterEach(() => {
	for (const session of sessions) session.dispose();
	sessions.length = 0;
});

describe('ExecutorPermissionsTable', () => {
	it('renders Local first and confirms first-apply Local reads changes', async () => {
		const workspace = workspaceSnapshot({
			scriptPolicyConfigured: false,
			localScriptLimits: { allowWorkspaceReads: false },
		});
		const pending = Promise.withResolvers<void>();
		const onSaveLocal = vi.fn<
			(base: WorkspaceScriptPolicySnapshot, enabled: boolean) => Promise<void>
		>(() => pending.promise);
		const { onDirty } = setup({ workspace, onSaveLocal });
		const rows = Array.from(
			document.querySelectorAll<HTMLElement>('[data-permission-executor]'),
		);
		expect(rows.map((row) => row.dataset.permissionExecutor)).toEqual(['local', remoteId]);
		const localRow = rowFor('local');
		expect(localRow.tabIndex).toBe(-1);
		expect(within(localRow).getByText('Private')).toBeTruthy();
		expect(within(localRow).getByText('Not available')).toBeTruthy();
		await waitFor(() =>
			expect(
				within(rowFor(remoteId)).getByRole('combobox', { name: 'CLI access for Worker' }),
			).toBeTruthy(),
		);

		const reads = within(localRow).getByRole<HTMLButtonElement>('switch', {
			name: 'Script workspace reads for Local',
		});
		expect(reads.getAttribute('aria-checked')).toBe('false');
		await fireEvent.click(reads);
		expect(onSaveLocal).not.toHaveBeenCalled();
		const confirm = within(localRow).getByRole('group', {
			name: 'Confirm Local workspace reads change',
		});
		expect(
			within(confirm).getByText(/Changing Local workspace reads completes script setup/),
		).toBeTruthy();
		expect(
			within(confirm).getByText(
				/Allows agent scripts on Local to read workspace chats and, when rules allow, manage chats, add rows to other chats and change schedules/,
			),
		).toBeTruthy();
		expect(reads.getAttribute('aria-checked')).toBe('true');
		await waitFor(() => expect(onDirty).toHaveBeenLastCalledWith(true));
		await fireEvent.click(within(confirm).getByRole('button', { name: 'Confirm and apply' }));
		expect(onSaveLocal).toHaveBeenCalledExactlyOnceWith(workspace, true);
		await waitFor(() =>
			expect(within(localRow).getByRole('status').textContent).toContain('Saving'),
		);
		pending.resolve();
		await waitFor(() =>
			expect(
				within(localRow).queryByRole('group', {
					name: 'Confirm Local workspace reads change',
				}),
			).toBeNull(),
		);
		await waitFor(() => expect(onDirty).toHaveBeenLastCalledWith(false));
	});

	it('applies narrowing Local reads changes immediately when scripts are configured', async () => {
		const workspace = workspaceSnapshot({
			scriptPolicyConfigured: true,
			localScriptLimits: { allowWorkspaceReads: true },
		});
		const pending = Promise.withResolvers<void>();
		const onSaveLocal = vi.fn<
			(base: WorkspaceScriptPolicySnapshot, enabled: boolean) => Promise<void>
		>(() => pending.promise);
		const { onDirty } = setup({ workspace, onSaveLocal });
		const localRow = rowFor('local');
		const reads = within(localRow).getByRole<HTMLButtonElement>('switch', {
			name: 'Script workspace reads for Local',
		});
		await fireEvent.click(reads);
		expect(
			within(localRow).queryByRole('group', { name: 'Confirm Local workspace reads change' }),
		).toBeNull();
		expect(onSaveLocal).toHaveBeenCalledExactlyOnceWith(workspace, false);
		expect(reads.getAttribute('aria-checked')).toBe('false');
		await waitFor(() => expect(onDirty).toHaveBeenLastCalledWith(true));
		pending.resolve();
		await waitFor(() => expect(onDirty).toHaveBeenLastCalledWith(false));
	});

	it('retains a pending Local change after failure and requires review when workspace settings change', async () => {
		const workspace = workspaceSnapshot({ scriptPolicyConfigured: false });
		const onSaveLocal = vi
			.fn()
			.mockRejectedValueOnce(new Error('Synthetic settings error'))
			.mockResolvedValueOnce(undefined);
		const { rerender, session, onDirty } = setup({ workspace, onSaveLocal });
		const localRow = rowFor('local');
		await fireEvent.click(
			within(localRow).getByRole('switch', { name: 'Script workspace reads for Local' }),
		);
		await fireEvent.click(
			within(localRow).getByRole('button', { name: 'Confirm and apply' }),
		);
		expect((await within(localRow).findByRole('alert')).textContent).toContain(
			'Synthetic settings error',
		);
		expect(
			within(localRow).getByRole('group', { name: 'Confirm Local workspace reads change' }),
		).toBeTruthy();

		const next = workspaceSnapshot({
			policyRevision: 'workspace-2',
			scriptPolicyConfigured: true,
			localScriptLimits: { allowWorkspaceReads: false },
		});
		await rerender({
			session,
			snapshot: next,
			localReady: true,
			disabled: false,
			onSaveLocal,
			onDirty,
		});
		expect(
			within(localRow).getByText(
				'Workspace settings changed. Review the current values before applying this change.',
			),
		).toBeTruthy();
		await fireEvent.click(
			within(localRow).getByRole('button', { name: 'Review settings' }),
		);
		await fireEvent.click(
			within(localRow).getByRole('button', { name: 'Confirm and apply' }),
		);
		expect(onSaveLocal).toHaveBeenCalledTimes(2);
		expect(onSaveLocal).toHaveBeenLastCalledWith(next, true);
		await waitFor(() =>
			expect(
				within(localRow).queryByRole('group', {
					name: 'Confirm Local workspace reads change',
				}),
			).toBeNull(),
		);
	});

	it('shows unknown policy states with retry and keeps readiness independent', async () => {
		const read = vi
			.fn()
			.mockRejectedValueOnce(new Error('Synthetic load failure'))
			.mockResolvedValueOnce(executorPolicy(remoteId, { cliPermissions: { mode: 'global' } }));
		const offline = {
			...remoteExecutor,
			availability: 'offline',
			direction: 'controller-connects',
		} satisfies ExecutorSnapshot;
		setup({ executors: [localExecutor, offline], read });
		const row = rowFor(remoteId);
		await waitFor(() =>
			expect(within(row).getByRole('alert').textContent).toContain('Synthetic load failure'),
		);
		expect(within(row).queryByRole('combobox', { name: 'CLI access for Worker' })).toBeNull();
		expect(within(row).getByText('Offline')).toBeTruthy();
		expect(within(row).getAllByText('Unknown').length).toBeGreaterThanOrEqual(2);
		await fireEvent.click(within(row).getByRole('button', { name: 'Reload policy' }));
		const mode = await waitFor(() =>
			within(row).getByRole<HTMLSelectElement>('combobox', { name: 'CLI access for Worker' }),
		);
		expect(mode.value).toBe('global');
		expect(read).toHaveBeenCalledTimes(2);
		expect(
			within(row).getByRole<HTMLButtonElement>('switch', {
				name: 'Script workspace reads for Worker',
			}).disabled,
		).toBe(false);
	});

	it('applies out-of-order remote responses to their own rows', async () => {
		const first = Promise.withResolvers<ExecutorScriptPolicySnapshot>();
		const second = Promise.withResolvers<ExecutorScriptPolicySnapshot>();
		const read = vi.fn<ExecutorPermissionsTransport['read']>((executorId) =>
			executorId === remoteId ? first.promise : second.promise,
		);
		setup({ executors: [localExecutor, remoteExecutor, labExecutor], read });
		const workerRow = rowFor(remoteId);
		const labRow = rowFor(secondRemoteId);
		expect(within(workerRow).getAllByText('Loading...').length).toBeGreaterThan(0);
		second.resolve(executorPolicy(secondRemoteId, { cliPermissions: { mode: 'full' } }));
		const labMode = await waitFor(() =>
			within(labRow).getByRole<HTMLSelectElement>('combobox', { name: 'CLI access for Lab' }),
		);
		expect(labMode.value).toBe('full');
		expect(
			within(workerRow).queryByRole('combobox', { name: 'CLI access for Worker' }),
		).toBeNull();
		first.resolve(executorPolicy(remoteId, { cliPermissions: { mode: 'global' } }));
		const workerMode = await waitFor(() =>
			within(workerRow).getByRole<HTMLSelectElement>('combobox', {
				name: 'CLI access for Worker',
			}),
		);
		expect(workerMode.value).toBe('global');
		expect(labMode.value).toBe('full');
	});

	it.each([
		['GET', 'before'],
		['GET', 'after'],
		['reads-only PUT', 'before'],
		['reads-only PUT', 'after'],
		['reads-only PUT', 'failed refresh'],
	])(
		'revalidates overlapping %s (%s)',
		async (operation, order) => {
			const refresh = Promise.withResolvers<ExecutorScriptPolicySnapshot>();
			const pending = Promise.withResolvers<ExecutorScriptPolicySnapshot>();
			const older = executorPolicy(remoteId, { cliPermissions: { mode: 'global' } });
			const read = vi.fn<ExecutorPermissionsTransport['read']>()
				.mockImplementationOnce(async () => operation === 'GET' ? pending.promise : older)
				.mockReturnValueOnce(refresh.promise);
			const { rerender, write, session } = setup({
				read,
				write: async () => pending.promise,
			});
			const row = rowFor(remoteId);
			const ui = within(row);
			if (operation === 'reads-only PUT') {
				await fireEvent.click(await ui.findByRole('switch', {
					name: 'Script workspace reads for Worker',
				}));
				await fireEvent.click(ui.getByRole('button', { name: 'Save Worker' }));
				await fireEvent.click(ui.getByRole('button', { name: 'Save and widen access' }));
				expect(write).toHaveBeenCalledOnce();
			}
			await rerender({
				snapshot: workspaceSnapshot({
					policyRevision: 'workspace-2',
					cliDefaults: {
						scope: 'all-executors',
						rules: order === 'before' ? { transcripts: 'allow' } : {},
					},
				}),
			});
			const confirmed = {
				...effectiveCli({ transcripts: 'allow' }),
				scope: 'all-executors' as const,
			};
			const reply = {
				...older,
				effectiveCliPermissions: order === 'before' ? older.effectiveCliPermissions : confirmed,
				scriptLimits: { allowWorkspaceReads: operation === 'reads-only PUT' },
			};
			pending.resolve(reply);
			await waitFor(() => expect(read).toHaveBeenCalledTimes(2));
			expect(session.row(remoteId)?.status).toBe('loading');
			expect(session.row(remoteId)?.snapshot).toBeNull();
			const current = { ...reply, effectiveCliPermissions: confirmed };
			if (order === 'failed refresh') {
				refresh.reject(new Error('Refresh failed'));
				expect(await ui.findByText('Refresh failed')).toBeTruthy();
				expect(session.row(remoteId)?.snapshot).toBeNull();
				read.mockResolvedValueOnce(current);
				await fireEvent.click(ui.getByRole('button', { name: 'Reload policy' }));
			} else {
				refresh.resolve(current);
			}
			await waitFor(() => expect(session.row(remoteId)?.snapshot).toBe(current));
			expect(write).toHaveBeenCalledTimes(operation === 'GET' ? 0 : 1);
			expect(read).toHaveBeenCalledTimes(order === 'failed refresh' ? 3 : 2);
			await fireEvent.click(await ui.findByRole('button', { name: 'Edit CLI rules for Worker' }));
			expect(ui.getByText('All executors')).toBeTruthy();
			const chats = await expandRuleGroup(row, 'Chats', 3);
			expect(within(ruleGroup(chats, 'Transcripts, search and exports')).getByText('Allow')).toBeTruthy();
		},
	);

	it('keeps a draft and stops automatic reads if defaults change again during revalidation', async () => {
		const base = executorPolicy(remoteId, { cliPermissions: { mode: 'custom' } });
		const pending = Promise.withResolvers<ExecutorScriptPolicySnapshot>();
		const refresh = Promise.withResolvers<ExecutorScriptPolicySnapshot>();
		const read = vi.fn<ExecutorPermissionsTransport['read']>()
			.mockResolvedValueOnce(base)
			.mockReturnValueOnce(pending.promise)
			.mockReturnValueOnce(refresh.promise)
			.mockResolvedValueOnce(base);
		const { rerender, session, write } = setup({ read });
		const ui = within(rowFor(remoteId));
		const reads = { name: 'Script workspace reads for Worker' };
		await fireEvent.click(await ui.findByRole('switch', reads));
		const reload = session.reload(remoteId);
		await rerender({
			snapshot: workspaceSnapshot({
				policyRevision: 'workspace-2',
				cliDefaults: { scope: 'this-executor', rules: { transcripts: 'allow' } },
			}),
		});
		pending.resolve(base);
		await waitFor(() => expect(read).toHaveBeenCalledTimes(3));
		await rerender({
			snapshot: workspaceSnapshot({
				policyRevision: 'workspace-3',
				cliDefaults: { scope: 'this-executor', rules: { execution: 'allow' } },
			}),
		});
		refresh.resolve(base);
		await reload;
		expect(read).toHaveBeenCalledTimes(3);
		expect(session.row(remoteId)?.status).toBe('unavailable');
		expect(session.row(remoteId)?.snapshot).toBeNull();
		await fireEvent.click(await ui.findByRole('button', { name: 'Reload policy' }));
		expect((await ui.findByRole('switch', reads)).getAttribute('aria-checked')).toBe('true');
		expect(ui.getByRole('button', { name: 'Save Worker' })).toBeTruthy();
		expect(write).not.toHaveBeenCalled();
	});

	it('labels selected Custom inheritance with confirmed access only for inherited rules', async () => {
		setup({
			read: async (id) => executorPolicy(id, {
				cliPermissions: { mode: 'custom', rules: { chat_metadata: 'allow' } },
				effectiveCliPermissions: effectiveCli({ transcripts: 'allow', chat_metadata: 'allow' }),
			}),
		});
		const row = rowFor(remoteId);
		await fireEvent.click(await within(row).findByRole('button', { name: 'Edit CLI rules for Worker' }));
		const chats = await expandRuleGroup(row, 'Chats', 3);
		expect(radio(chats, 'Transcripts, search and exports', 'Global (Allow)').checked).toBe(true);
		expect(radio(chats, 'Chat metadata', 'Global (Deny)').checked).toBe(false);
	});

	it('renders confirmed CLI rules and scope until workspace defaults change', async () => {
		const workspace = workspaceSnapshot({
			cliDefaults: { scope: 'all-executors', rules: {} },
		});
		const { rerender, session, onSaveLocal, onDirty } = setup({
			workspace,
			read: vi.fn<ExecutorPermissionsTransport['read']>(async (executorId) =>
				executorPolicy(executorId, {
					cliPermissions: { mode: 'global' },
					effectiveCliPermissions: { ...effectiveCli({ transcripts: 'allow' }), scope: 'all-executors' },
				}),
			),
		});
		const row = rowFor(remoteId);
		await waitFor(() =>
			expect(
				within(row).getByRole('combobox', { name: 'CLI access for Worker' }),
			).toBeTruthy(),
		);
		await fireEvent.click(within(row).getByRole('button', { name: 'Edit CLI rules for Worker' }));
		expect(within(row).getByText('All executors')).toBeTruthy();
		expect(
			within(row).getByText('Global follows the workspace CLI rules and execution scope.'),
		).toBeTruthy();
		const chats = await expandRuleGroup(row, 'Chats', 3);
		expect(within(ruleGroup(chats, 'Transcripts, search and exports')).getByText('Allow')).toBeTruthy();
		expect(within(ruleGroup(chats, 'Workspace-wide reads')).getByText('Deny')).toBeTruthy();

		const next = workspaceSnapshot({
			cliDefaults: { scope: 'this-executor', rules: { transcripts: 'deny' } },
		});
		await rerender({
			session,
			snapshot: next,
			localReady: true,
			disabled: false,
			onSaveLocal,
			onDirty,
		});
		await waitFor(() => expect(within(row).getByText('This executor only')).toBeTruthy());
		const chatsAfter = await expandRuleGroup(row, 'Chats', 3);
		expect(within(ruleGroup(chatsAfter, 'Transcripts, search and exports')).getByText('Deny')).toBeTruthy();
	});

	it('retires an open Custom confirmation and requires review against confirmed defaults', async () => {
		const workspace = workspaceSnapshot({
			cliDefaults: { scope: 'this-executor', rules: { transcripts: 'allow' } },
		});
		const { rerender, write } = setup({ workspace });
		const ui = within(rowFor(remoteId));
		const mode = await ui.findByRole('combobox', { name: 'CLI access for Worker' });
		await fireEvent.change(mode, { target: { value: 'custom' } });
		await fireEvent.click(ui.getByRole('button', { name: 'Save Worker' }));
		expect(ui.getByText('Allows Transcripts, search and exports through garcon-cli.')).toBeTruthy();
		await rerender({ disabled: true });
		expect(ui.queryByRole('button', { name: 'Save and widen access' })).toBeNull();
		expect(ui.getByRole<HTMLButtonElement>('button', { name: 'Save Worker' }).disabled).toBe(true);
		await rerender({
			disabled: false,
			snapshot: workspaceSnapshot({
				policyRevision: 'workspace-2',
				cliDefaults: { scope: 'this-executor', rules: { execution: 'allow' } },
			}),
		});
		expect(ui.queryByRole('button', { name: 'Save and widen access' })).toBeNull();
		await fireEvent.click(ui.getByRole('button', { name: 'Save Worker' }));
		expect(ui.getByText('Allows Start and resume through garcon-cli.')).toBeTruthy();
		expect(write).not.toHaveBeenCalled();
		await fireEvent.click(ui.getByRole('button', { name: 'Save and widen access' }));
		await waitFor(() => expect(write).toHaveBeenCalledOnce());
	});

	it('allows an independent reads-only save while workspace defaults are unresolved', async () => {
		const { rerender, write } = setup({
			read: async (id) => executorPolicy(id, { cliPermissions: { mode: 'global' } }),
			write: async (id, request) => ({
				...savedPolicy(id, request),
				effectiveCliPermissions: {
					...effectiveCli({ transcripts: 'allow' }),
					scope: 'all-executors',
				},
			}),
		});
		const ui = within(rowFor(remoteId));
		await fireEvent.click(await ui.findByRole('switch', { name: 'Script workspace reads for Worker' }));
		await rerender({ cliDefaultsBlock: 'Review workspace settings' });
		await fireEvent.click(ui.getByRole('button', { name: 'Save Worker' }));
		await fireEvent.click(ui.getByRole('button', { name: 'Save and widen access' }));
		await waitFor(() => expect(write).toHaveBeenCalledOnce());
		expect(write.mock.calls[0][1]).not.toHaveProperty('reviewedCliDefaults');
		expect(write.mock.calls[0][1]).toMatchObject({
			cliPermissions: { mode: 'global' },
			scriptLimits: { allowWorkspaceReads: true },
		});
		await fireEvent.click(ui.getByRole('button', { name: 'Edit CLI rules for Worker' }));
		expect(ui.getByText('All executors')).toBeTruthy();
		const chats = await expandRuleGroup(rowFor(remoteId), 'Chats', 3);
		const transcripts = ruleGroup(chats, 'Transcripts, search and exports');
		expect(within(transcripts).getByText('Allow')).toBeTruthy();
	});

	it('edits Custom rules with scope, bulk patches, changed-only filtering and undo', async () => {
		const workspace = workspaceSnapshot({
			cliDefaults: { scope: 'this-executor', rules: { transcripts: 'allow' } },
		});
		const base = executorPolicy(remoteId, {
			scriptLimits: { allowWorkspaceReads: true },
			effectiveCliPermissions: effectiveCli({ chat_metadata: 'allow', transcripts: 'allow' }),
			cliPermissions: {
				mode: 'custom',
				scope: 'this-executor',
				rules: { chat_metadata: 'allow' },
			},
		});
		const write = vi.fn<ExecutorPermissionsTransport['write']>(
			async (executorId, request) => savedPolicy(executorId, request),
		);
		setup({
			workspace,
			read: vi.fn<ExecutorPermissionsTransport['read']>(async (executorId) => ({ ...base, executorId })),
			write,
		});
		const row = rowFor(remoteId);
		const mode = await waitFor(() =>
			within(row).getByRole<HTMLSelectElement>('combobox', { name: 'CLI access for Worker' }),
		);
		expect(mode.value).toBe('custom');
		await fireEvent.click(within(row).getByRole('button', { name: 'Edit CLI rules for Worker' }));
		const scope = within(row).getByRole<HTMLSelectElement>('combobox', {
			name: 'Execution scope',
		});
		expect(scope.value).toBe('this-executor');
		const chats = await expandRuleGroup(row, 'Chats', 3);
		expect(radio(chats, 'Transcripts, search and exports', 'Global (Allow)')).toBeTruthy();
		expect(radio(chats, 'Workspace-wide reads', 'Global (Deny)')).toBeTruthy();
		await fireEvent.click(radio(chats, 'Transcripts, search and exports', 'Allow'));
		await fireEvent.click(within(row).getByRole('checkbox', { name: 'Changed only' }));
		expect(within(row).getByText('Changes (1)')).toBeTruthy();
		expect(within(row).getByText('Chats (1)')).toBeTruthy();
		expect(within(row).queryByText('Workspace-wide reads')).toBeNull();
		await fireEvent.click(within(row).getByRole('checkbox', { name: 'Changed only' }));
		const chatsAgain = await expandRuleGroup(row, 'Chats', 3);
		await fireEvent.click(within(chatsAgain).getByRole('button', { name: 'Deny (3)' }));
		expect(within(row).getByText(/Changed 3\. Skipped 0\./)).toBeTruthy();
		expect(radio(chatsAgain, 'Transcripts, search and exports', 'Deny').checked).toBe(true);
		expect(radio(chatsAgain, 'Workspace-wide reads', 'Deny').checked).toBe(true);
		await fireEvent.click(within(row).getByRole('button', { name: 'Undo group change' }));
		expect(within(row).getByText(/Restored 3\./)).toBeTruthy();
		expect(radio(chatsAgain, 'Transcripts, search and exports', 'Allow').checked).toBe(true);
		expect(radio(chatsAgain, 'Workspace-wide reads', 'Global (Deny)').checked).toBe(true);
		await fireEvent.click(radio(chatsAgain, 'Workspace-wide reads', 'Allow'));
		await fireEvent.change(scope, { target: { value: 'all-executors' } });
		await fireEvent.click(within(row).getByRole('button', { name: 'Save Worker' }));
		expect(write).not.toHaveBeenCalled();
		const widening = within(row).getByRole('group', {
			name: 'This change widens access on Worker',
		});
		expect(
			within(widening).getByText(/Allows Workspace-wide reads through garcon-cli\./),
		).toBeTruthy();
		expect(
			within(widening).getByText(/Lets garcon-cli target other executors as well as Worker\./),
		).toBeTruthy();
		await fireEvent.click(
			within(widening).getByRole('button', { name: 'Save and widen access' }),
		);
		await waitFor(() => expect(write).toHaveBeenCalledOnce());
		expect(write).toHaveBeenCalledExactlyOnceWith(
			remoteId,
			{
				policyRevision: 'executor-1',
				reviewedCliDefaults: workspace.cliDefaults,
				scriptLimits: { allowWorkspaceReads: true },
				cliPermissions: {
					mode: 'custom',
					scope: 'all-executors',
					rules: {
						chat_metadata: 'allow',
						transcripts: 'allow',
						workspace_read: 'allow',
					},
				},
				allowExecutorManagement: false,
			},
			expect.any(AbortSignal),
		);
	});

	it('resets Custom scope and rules with the read-only preset without Ask', async () => {
		const base = executorPolicy(remoteId, {
			scriptLimits: { allowWorkspaceReads: true },
			cliPermissions: {
				mode: 'custom',
				scope: 'all-executors',
				rules: { ...ALL_ALLOW_CLI },
			},
		});
		const write = vi.fn<ExecutorPermissionsTransport['write']>(
			async (executorId, request) => savedPolicy(executorId, request),
		);
		setup({
			read: vi.fn<ExecutorPermissionsTransport['read']>(async (executorId) => ({ ...base, executorId })),
			write,
		});
		const row = rowFor(remoteId);
		await waitFor(() =>
			expect(
				within(row).getByRole('combobox', { name: 'CLI access for Worker' }),
			).toBeTruthy(),
		);
		await fireEvent.click(within(row).getByRole('button', { name: 'Edit CLI rules for Worker' }));
		const scope = within(row).getByRole<HTMLSelectElement>('combobox', {
			name: 'Execution scope',
		});
		expect(scope.value).toBe('all-executors');
		await fireEvent.click(within(row).getByRole('button', { name: 'Use read-only rules' }));
		expect(scope.value).toBe('this-executor');
		expect(within(row).queryByRole('radio', { name: 'Ask' })).toBeNull();
		const chats = await expandRuleGroup(row, 'Chats', 3);
		expect(radio(chats, 'Chat metadata', 'Allow').checked).toBe(true);
		expect(radio(chats, 'Transcripts, search and exports', 'Allow').checked).toBe(true);
		expect(radio(chats, 'Workspace-wide reads', 'Deny').checked).toBe(true);
		const execution = await expandRuleGroup(row, 'Execution', 3);
		expect(radio(execution, 'Start and resume', 'Deny').checked).toBe(true);
		const tickets = await expandRuleGroup(row, 'Tickets', 2);
		expect(radio(tickets, 'Write tickets', 'Deny').checked).toBe(true);
		await fireEvent.click(within(row).getByRole('button', { name: 'Save Worker' }));
		expect(
			within(row).queryByRole('group', { name: 'This change widens access on Worker' }),
		).toBeNull();
		await waitFor(() => expect(write).toHaveBeenCalledOnce());
		expect(write.mock.calls[0][1].cliPermissions).toEqual({
			mode: 'custom',
			scope: 'this-executor',
			rules: {
				chat_metadata: 'allow',
				transcripts: 'allow',
				read_tickets: 'allow',
				read_schedules: 'allow',
				workspace_read: 'deny',
				write_tickets: 'deny',
				execution: 'deny',
				control: 'deny',
				write_schedules: 'deny',
				provider_permissions: 'deny',
				maintenance: 'deny',
			},
		});
	});

	it('keeps retained management while Off and confirms widening before saving', async () => {
		const base = executorPolicy(remoteId, {
			allowExecutorManagement: true,
			cliPermissions: { mode: 'off' },
		});
		const write = vi.fn<ExecutorPermissionsTransport['write']>(
			async (executorId, request) => savedPolicy(executorId, request),
		);
		setup({
			read: vi.fn<ExecutorPermissionsTransport['read']>(async (executorId) => ({ ...base, executorId })),
			write,
		});
		const row = rowFor(remoteId);
		const mode = await waitFor(() =>
			within(row).getByRole<HTMLSelectElement>('combobox', { name: 'CLI access for Worker' }),
		);
		const management = within(row).getByRole<HTMLButtonElement>('switch', {
			name: 'Allow executor management for Worker',
		});
		expect(management.disabled).toBe(true);
		expect(management.getAttribute('aria-checked')).toBe('true');
		expect(within(row).getByText('Disabled while CLI is Off')).toBeTruthy();
		await fireEvent.change(mode, { target: { value: 'full' } });
		expect(management.disabled).toBe(false);
		expect(management.getAttribute('aria-checked')).toBe('true');
		expect(write).not.toHaveBeenCalled();
		await fireEvent.click(within(row).getByRole('button', { name: 'Save Worker' }));
		expect(write).not.toHaveBeenCalled();
		const widening = within(row).getByRole('group', {
			name: 'This change widens access on Worker',
		});
		expect(
			within(widening).getByText(/CLI access runs as the worker OS account on Worker/),
		).toBeTruthy();
		expect(
			within(widening).getByText(/Allows Chat metadata, Transcripts, search and exports/),
		).toBeTruthy();
		expect(
			within(widening).getByText(
				'Executor management was kept while CLI access was Off. Saving makes it active again.',
			),
		).toBeTruthy();
		await fireEvent.click(within(widening).getByRole('button', { name: 'Back to editing' }));
		await waitFor(() =>
			expect(document.activeElement).toBe(
				within(row).getByRole('button', { name: 'Save Worker' }),
			),
		);
		await fireEvent.click(within(row).getByRole('button', { name: 'Save Worker' }));
		await fireEvent.click(
			within(row).getByRole('button', { name: 'Save and widen access' }),
		);
		await waitFor(() => expect(write).toHaveBeenCalledOnce());
		expect(write).toHaveBeenCalledExactlyOnceWith(
			remoteId,
			{
				policyRevision: 'executor-1',
				scriptLimits: { allowWorkspaceReads: false },
				cliPermissions: { mode: 'full' },
				allowExecutorManagement: true,
			},
			expect.any(AbortSignal),
		);
	});

	it.each(['full', 'global'] as const)('revokes %s access while defaults are unresolved', async (modeBefore) => {
		const base = executorPolicy(remoteId, {
			scriptLimits: { allowWorkspaceReads: true },
			cliPermissions: { mode: modeBefore },
			allowExecutorManagement: true,
		});
		const write = vi.fn<ExecutorPermissionsTransport['write']>(
			async (executorId, request) => savedPolicy(executorId, request),
		);
		const { rerender } = setup({
			read: vi.fn<ExecutorPermissionsTransport['read']>(async (executorId) => ({ ...base, executorId })),
			write,
		});
		await rerender({ cliDefaultsBlock: 'Review workspace settings' });
		const row = rowFor(remoteId);
		const mode = await waitFor(() =>
			within(row).getByRole<HTMLSelectElement>('combobox', { name: 'CLI access for Worker' }),
		);
		await fireEvent.change(mode, { target: { value: 'off' } });
		await fireEvent.click(within(row).getByRole('button', { name: 'Save Worker' }));
		expect(
			within(row).queryByRole('group', { name: 'This change widens access on Worker' }),
		).toBeNull();
		await waitFor(() => expect(write).toHaveBeenCalledOnce());
		expect(write).toHaveBeenCalledExactlyOnceWith(
			remoteId,
			{
				policyRevision: 'executor-1',
				scriptLimits: { allowWorkspaceReads: true },
				cliPermissions: { mode: 'off' },
				allowExecutorManagement: true,
			},
			expect.any(AbortSignal),
		);
	});

	it('confirms enabling script workspace reads and keeps CLI policy unchanged', async () => {
		const base = executorPolicy(remoteId, {
			scriptLimits: { allowWorkspaceReads: false },
			cliPermissions: { mode: 'full' },
			allowExecutorManagement: true,
		});
		const write = vi.fn<ExecutorPermissionsTransport['write']>(
			async (executorId, request) => savedPolicy(executorId, request),
		);
		setup({
			read: vi.fn<ExecutorPermissionsTransport['read']>(async (executorId) => ({ ...base, executorId })),
			write,
		});
		const row = rowFor(remoteId);
		const mode = await waitFor(() =>
			within(row).getByRole<HTMLSelectElement>('combobox', { name: 'CLI access for Worker' }),
		);
		const reads = within(row).getByRole<HTMLButtonElement>('switch', {
			name: 'Script workspace reads for Worker',
		});
		await fireEvent.click(reads);
		expect(mode.value).toBe('full');
		await fireEvent.click(within(row).getByRole('button', { name: 'Save Worker' }));
		const widening = within(row).getByRole('group', {
			name: 'This change widens access on Worker',
		});
		expect(
			within(widening).getByText(
				/Allows agent scripts on Worker to read workspace chats and, when rules allow, manage chats, add rows to other chats and change schedules/,
			),
		).toBeTruthy();
		expect(within(widening).queryByText(/Turns on executor management/)).toBeNull();
		await fireEvent.click(
			within(widening).getByRole('button', { name: 'Save and widen access' }),
		);
		await waitFor(() => expect(write).toHaveBeenCalledOnce());
		expect(write).toHaveBeenCalledExactlyOnceWith(
			remoteId,
			{
				policyRevision: 'executor-1',
				scriptLimits: { allowWorkspaceReads: true },
				cliPermissions: { mode: 'full' },
				allowExecutorManagement: true,
			},
			expect.any(AbortSignal),
		);
	});

	it('ignores reverted Custom rules and scope when rebasing a reads-only edit', async () => {
		const base = executorPolicy(remoteId, {
			policyRevision: 'rev-1',
			cliPermissions: { mode: 'off' },
			scriptLimits: { allowWorkspaceReads: true },
		});
		const refreshed = executorPolicy(remoteId, {
			...base,
			policyRevision: 'rev-2',
			cliPermissions: {
				mode: 'custom',
				scope: 'this-executor',
				rules: { transcripts: 'allow' },
			},
		});
		const read = vi
			.fn<ExecutorPermissionsTransport['read']>()
			.mockResolvedValueOnce(base)
			.mockResolvedValueOnce(refreshed);
		const write = vi
			.fn<ExecutorPermissionsTransport['write']>()
			.mockRejectedValueOnce(new ApiError(409, 'changed', 'SCRIPT_POLICY_CHANGED'))
			.mockImplementation(async (id, request) => savedPolicy(id, request, 'rev-3'));
		setup({ read, write });
		const row = rowFor(remoteId);
		const ui = within(row);
		const mode = await ui.findByRole('combobox', { name: 'CLI access for Worker' });
		await fireEvent.change(mode, { target: { value: 'custom' } });
		const chats = await expandRuleGroup(row, 'Chats', 3);
		await fireEvent.click(radio(chats, 'Transcripts, search and exports', 'Deny'));
		await fireEvent.change(ui.getByRole('combobox', { name: 'Execution scope' }), {
			target: { value: 'all-executors' },
		});
		await fireEvent.change(mode, { target: { value: 'off' } });
		await fireEvent.click(ui.getByRole('switch', { name: 'Script workspace reads for Worker' }));
		await fireEvent.click(ui.getByRole('button', { name: 'Save Worker' }));
		const accept = await ui.findByRole<HTMLButtonElement>('button', { name: 'Accept updated policy' });
		await waitFor(() => expect(accept.disabled).toBe(false));
		await fireEvent.click(accept);
		expect(write).toHaveBeenCalledOnce();
		expect(write.mock.calls[0][1].cliPermissions).toEqual({ mode: 'off' });
		await fireEvent.click(ui.getByRole('button', { name: 'Save Worker' }));
		await waitFor(() => expect(write).toHaveBeenCalledTimes(2));
		expect(write.mock.calls[1][1]).toMatchObject({
			policyRevision: 'rev-2',
			scriptLimits: { allowWorkspaceReads: false },
		});
		expect(write.mock.calls[1][1].cliPermissions).toEqual(refreshed.cliPermissions);
	});

	it.each(['independent', 'removal', 'overlap', 'mode'])(
		'reviews Custom rule changes after a 409 (%s)',
		async (scenario) => {
			const base = executorPolicy(remoteId, {
				policyRevision: 'rev-1',
				cliPermissions: {
					mode: 'custom',
					scope: 'this-executor',
					rules: { chat_metadata: 'allow', transcripts: 'allow' },
				},
			});
			const refreshed = executorPolicy(remoteId, {
				policyRevision: 'rev-2',
				cliPermissions:
					scenario === 'mode'
						? { mode: 'off' }
						: {
								mode: 'custom',
								scope: 'all-executors',
								rules: {
									chat_metadata: scenario === 'overlap' ? 'deny' : 'allow',
									transcripts: 'deny',
								},
							},
			});
			const read = vi
				.fn<ExecutorPermissionsTransport['read']>()
				.mockResolvedValueOnce(base)
				.mockResolvedValueOnce(refreshed);
			const write = vi
				.fn<ExecutorPermissionsTransport['write']>()
				.mockRejectedValueOnce(new ApiError(409, 'changed', 'SCRIPT_POLICY_CHANGED'))
				.mockImplementation(async (id, request) => savedPolicy(id, request, 'rev-3'));
			setup({ read, write });
			const row = rowFor(remoteId);
			const ui = within(row);
			await fireEvent.click(await ui.findByRole('button', { name: 'Edit CLI rules for Worker' }));
			const chats = await expandRuleGroup(row, 'Chats', 3);
			const remove = scenario === 'removal' || scenario === 'overlap';
			await fireEvent.click(radio(chats, 'Chat metadata', remove ? 'Global (Deny)' : 'Deny'));
			await fireEvent.click(ui.getByRole('button', { name: 'Save Worker' }));
			const accept = await ui.findByRole<HTMLButtonElement>('button', {
				name: 'Accept updated policy',
			});
			if (scenario === 'mode' || scenario === 'overlap') {
				expect(accept.disabled).toBe(true);
				const choice = ui.getByRole('combobox', {
					name:
						scenario === 'mode'
							? /Leaving Custom/
							: /Chat metadata — previously Allow, updated Deny, draft Global/,
				});
				await fireEvent.change(choice, { target: { value: 'draft' } });
			}
			await waitFor(() => expect(accept.disabled).toBe(false));
			await fireEvent.click(accept);
			expect(write).toHaveBeenCalledOnce();
			await fireEvent.click(ui.getByRole('button', { name: 'Save Worker' }));
			if (scenario === 'mode') {
				expect(write).toHaveBeenCalledOnce();
				await fireEvent.click(ui.getByRole('button', { name: 'Save and widen access' }));
			}
			await waitFor(() => expect(write).toHaveBeenCalledTimes(2));
			expect(write.mock.calls[1]?.[1]).toMatchObject({ policyRevision: 'rev-2' });
			expect(write.mock.calls[1]?.[1].cliPermissions).toEqual({
				mode: 'custom',
				scope: scenario === 'mode' ? 'this-executor' : 'all-executors',
				rules: {
					...(remove ? {} : { chat_metadata: 'deny' }),
					transcripts: scenario === 'mode' ? 'allow' : 'deny',
				},
			});
		},
	);

	it('keeps the draft at its captured revision across a conflict and requires review before saving', async () => {
		const base = executorPolicy(remoteId, {
			policyRevision: 'rev-1',
			cliPermissions: { mode: 'off' },
			allowExecutorManagement: false,
			scriptLimits: { allowWorkspaceReads: false },
		});
		const refreshed = executorPolicy(remoteId, {
			policyRevision: 'rev-2',
			cliPermissions: { mode: 'global' },
			allowExecutorManagement: true,
			scriptLimits: { allowWorkspaceReads: false },
		});
		const read = vi
			.fn<ExecutorPermissionsTransport['read']>()
			.mockResolvedValueOnce(base)
			.mockResolvedValueOnce(refreshed);
		const write = vi
			.fn<ExecutorPermissionsTransport['write']>()
			.mockRejectedValueOnce(
				new ApiError(409, 'Executor script policy changed', 'SCRIPT_POLICY_CHANGED'),
			)
			.mockImplementation(async (executorId, request) =>
				savedPolicy(executorId, request, 'rev-3'),
			);
		setup({ read, write });
		const row = rowFor(remoteId);
		const reads = await waitFor(() =>
			within(row).getByRole<HTMLButtonElement>('switch', {
				name: 'Script workspace reads for Worker',
			}),
		);
		await fireEvent.click(reads);
		await fireEvent.click(within(row).getByRole('button', { name: 'Save Worker' }));
		await fireEvent.click(
			within(row).getByRole('button', { name: 'Save and widen access' }),
		);
		await waitFor(() =>
			expect(
				within(row).getByText(/The saved policy for Worker changed while you were editing/),
			).toBeTruthy(),
		);
		expect(read).toHaveBeenCalledTimes(2);
		expect(write).toHaveBeenCalledOnce();
		expect(reads.getAttribute('aria-checked')).toBe('true');
		expect(
			within(row).getByRole<HTMLSelectElement>('combobox', { name: 'CLI access for Worker' })
				.value,
		).toBe('off');
		const panel = panelFor(
			within(row).getByText(/The saved policy for Worker changed while you were editing/),
			'status',
		);
		expect(within(panel).getByText('Updated saved policy')).toBeTruthy();
		expect(within(panel).getByText('Global')).toBeTruthy();
		expect(within(panel).getByText('On')).toBeTruthy();
		const saveBeforeReview = await waitFor(() =>
			within(row).getByRole<HTMLButtonElement>('button', { name: 'Save Worker' }),
		);
		expect(saveBeforeReview.disabled).toBe(true);
		await fireEvent.click(
			within(panel).getByRole('button', { name: 'Accept updated policy' }),
		);
		await waitFor(() =>
			expect(
				within(row).queryByText(/The saved policy for Worker changed while you were editing/),
			).toBeNull(),
		);
		expect(
			within(row).getByRole<HTMLSelectElement>('combobox', { name: 'CLI access for Worker' })
				.value,
		).toBe('global');
		expect(reads.getAttribute('aria-checked')).toBe('true');
		const saveAfter = within(row).getByRole<HTMLButtonElement>('button', {
			name: 'Save Worker',
		});
		expect(saveAfter.disabled).toBe(false);
		await fireEvent.click(saveAfter);
		const widening = within(row).getByRole('group', {
			name: 'This change widens access on Worker',
		});
		expect(
			within(widening).getByText(
				/Allows agent scripts on Worker to read workspace chats and, when rules allow, manage chats, add rows to other chats and change schedules/,
			),
		).toBeTruthy();
		await fireEvent.click(
			within(widening).getByRole('button', { name: 'Save and widen access' }),
		);
		await waitFor(() => expect(write).toHaveBeenCalledTimes(2));
		expect(write.mock.calls[1][1]).toEqual({
			policyRevision: 'rev-2',
			scriptLimits: { allowWorkspaceReads: true },
			cliPermissions: { mode: 'global' },
			allowExecutorManagement: true,
		});
	});

	it('keeps conflict review unavailable when the conflict refresh fails until an explicit reload', async () => {
		const base = executorPolicy(remoteId, { policyRevision: 'rev-1' });
		const refreshed = executorPolicy(remoteId, {
			policyRevision: 'rev-3',
			cliPermissions: { mode: 'full' },
		});
		const read = vi
			.fn()
			.mockResolvedValueOnce(base)
			.mockRejectedValueOnce(new Error('Refresh failed'))
			.mockResolvedValueOnce(refreshed);
		const write = vi
			.fn()
			.mockRejectedValueOnce(new ApiError(409, 'changed', 'SCRIPT_POLICY_CHANGED'));
		setup({ read, write });
		const row = rowFor(remoteId);
		const mode = await waitFor(() =>
			within(row).getByRole<HTMLSelectElement>('combobox', { name: 'CLI access for Worker' }),
		);
		await fireEvent.change(mode, { target: { value: 'full' } });
		await fireEvent.click(within(row).getByRole('button', { name: 'Save Worker' }));
		await fireEvent.click(
			within(row).getByRole('button', { name: 'Save and widen access' }),
		);
		await waitFor(() =>
			expect(
				within(row).getByText(/The updated policy could not be loaded/),
			).toBeTruthy(),
		);
		expect(within(row).getByText('Refresh failed')).toBeTruthy();
		expect(
			within(row).queryByRole('button', { name: 'Accept updated policy' }),
		).toBeNull();
		await fireEvent.click(within(row).getByRole('button', { name: 'Reload policy' }));
		await waitFor(() =>
			expect(
				within(row).getByRole('button', { name: 'Accept updated policy' }),
			).toBeTruthy(),
		);
		expect(read).toHaveBeenCalledTimes(3);
		await fireEvent.click(
			within(row).getByRole('button', { name: 'Accept updated policy' }),
		);
		await waitFor(() =>
			expect(within(row).queryByRole('button', { name: 'Save Worker' })).toBeNull(),
		);
		expect(mode.value).toBe('full');
	});

	it('keeps the draft after an uncertain save and requires explicit reload before retrying', async () => {
		const base = executorPolicy(remoteId, {
			policyRevision: 'rev-1',
			cliPermissions: { mode: 'full' },
			allowExecutorManagement: false,
		});
		const read = vi
			.fn<ExecutorPermissionsTransport['read']>()
			.mockResolvedValueOnce(base)
			.mockResolvedValueOnce(base);
		const write = vi
			.fn<ExecutorPermissionsTransport['write']>()
			.mockRejectedValueOnce(new TypeError('network down'))
			.mockImplementation(async (executorId, request) =>
				savedPolicy(executorId, request, 'rev-2'),
			);
		setup({ read, write });
		const row = rowFor(remoteId);
		const management = await waitFor(() =>
			within(row).getByRole<HTMLButtonElement>('switch', {
				name: 'Allow executor management for Worker',
			}),
		);
		await fireEvent.click(management);
		expect(management.getAttribute('aria-checked')).toBe('true');
		await fireEvent.click(within(row).getByRole('button', { name: 'Save Worker' }));
		await fireEvent.click(
			within(row).getByRole('button', { name: 'Save and widen access' }),
		);
		await waitFor(() => expect(within(row).getByText('Save outcome unknown')).toBeTruthy());
		expect(read).toHaveBeenCalledTimes(1);
		expect(write).toHaveBeenCalledTimes(1);
		expect(management.getAttribute('aria-checked')).toBe('true');
		expect(within(row).getByText('network down')).toBeTruthy();
		await fireEvent.click(within(row).getByRole('button', { name: 'Reload policy' }));
		await waitFor(() => expect(read).toHaveBeenCalledTimes(2));
		await waitFor(() =>
			expect(within(row).queryByText('Save outcome unknown')).toBeNull(),
		);
		expect(
			within(row).getByRole<HTMLButtonElement>('button', { name: 'Save Worker' }).disabled,
		).toBe(false);
		await fireEvent.click(within(row).getByRole('button', { name: 'Save Worker' }));
		await fireEvent.click(
			within(row).getByRole('button', { name: 'Save and widen access' }),
		);
		await waitFor(() => expect(write).toHaveBeenCalledTimes(2));
	});

	it('retains the draft and shows a definite rejection without claiming success', async () => {
		const base = executorPolicy(remoteId, {
			cliPermissions: { mode: 'full' },
			allowExecutorManagement: false,
		});
		const read = vi.fn<ExecutorPermissionsTransport['read']>(async (executorId) => ({
			...base,
			executorId,
		}));
		const write = vi
			.fn<ExecutorPermissionsTransport['write']>()
			.mockRejectedValueOnce(new ApiError(400, 'Invalid script policy', 'VALIDATION_FAILED'));
		setup({ read, write });
		const row = rowFor(remoteId);
		const management = await waitFor(() =>
			within(row).getByRole<HTMLButtonElement>('switch', {
				name: 'Allow executor management for Worker',
			}),
		);
		await fireEvent.click(management);
		await fireEvent.click(within(row).getByRole('button', { name: 'Save Worker' }));
		await fireEvent.click(
			within(row).getByRole('button', { name: 'Save and widen access' }),
		);
		expect((await within(row).findByRole('alert')).textContent).toContain(
			'Invalid script policy',
		);
		expect(management.getAttribute('aria-checked')).toBe('true');
		expect(within(row).getByRole('button', { name: 'Save Worker' })).toBeTruthy();
		expect(write).toHaveBeenCalledOnce();
	});

	async function stageGlobalForReplacement() {
		const base = executorPolicy(remoteId, {
			policyRevision: 'rev-1',
			cliPermissions: { mode: 'off' },
		});
		const read = vi.fn<ExecutorPermissionsTransport['read']>(async (executorId) => ({
			...base,
			executorId,
		}));
		const { executors, onDirty } = setup({ read });
		const row = rowFor(remoteId);
		const mode = () =>
			within(row).getByRole<HTMLSelectElement>('combobox', { name: 'CLI access for Worker' });
		await fireEvent.change(await waitFor(mode), { target: { value: 'global' } });
		await waitFor(() => expect(onDirty).toHaveBeenLastCalledWith(true));
		read.mockResolvedValueOnce(
			executorPolicy(remoteId, {
				policyRevision: 'rev-new',
				cliPermissions: { mode: 'full' },
			}),
		);
		const replace = () =>
			executors.applySnapshot([
				localExecutor,
				{ ...remoteExecutor, instanceId: 'synthetic-remote-instance-two' },
			]);
		return { mode, row, executors, onDirty, replace };
	}

	it('drops reverted edits on executor replacement but keeps Custom scope through Off', async () => {
		const { mode, row, onDirty, replace } = await stageGlobalForReplacement();
		const scope = () =>
			within(row).getByRole<HTMLSelectElement>('combobox', { name: 'Execution scope' });
		await fireEvent.change(mode(), { target: { value: 'custom' } });
		await fireEvent.change(scope(), { target: { value: 'all-executors' } });
		await fireEvent.change(mode(), { target: { value: 'off' } });
		await fireEvent.change(mode(), { target: { value: 'custom' } });
		expect(scope().value).toBe('all-executors');
		await fireEvent.change(mode(), { target: { value: 'global' } });
		await fireEvent.change(mode(), { target: { value: 'off' } });
		await waitFor(() => expect(onDirty).toHaveBeenLastCalledWith(false));
		replace();
		await waitFor(() => expect(mode().value).toBe('full'));
		expect(onDirty).toHaveBeenLastCalledWith(false);
	});

	it('keeps a draft across executor replacement for review and clears dirty state on deletion', async () => {
		const { mode, row, executors, onDirty, replace } = await stageGlobalForReplacement();
		replace();
		await waitFor(() =>
			expect(
				within(row).getByText(/The saved policy for Worker changed while you were editing/),
			).toBeTruthy(),
		);
		expect(mode().value).toBe('global');
		await fireEvent.change(within(row).getByRole('combobox', { name: 'CLI access' }), {
			target: { value: 'draft' },
		});
		await fireEvent.click(
			within(row).getByRole('button', { name: 'Accept updated policy' }),
		);
		await waitFor(() =>
			expect(
				within(row).queryByText(/The saved policy for Worker changed while you were editing/),
			).toBeNull(),
		);
		expect(mode().value).toBe('global');
		executors.applySnapshot([localExecutor]);
		await waitFor(() =>
			expect(document.querySelector(`[data-permission-executor="${remoteId}"]`)).toBeNull(),
		);
		await waitFor(() => expect(onDirty).toHaveBeenLastCalledWith(false));
	});

	it('reports dirty drafts, discards them on Cancel and returns focus to the row toggle', async () => {
		const base = executorPolicy(remoteId, {
			cliPermissions: { mode: 'full' },
			allowExecutorManagement: false,
		});
		const { onDirty } = setup({
			read: vi.fn<ExecutorPermissionsTransport['read']>(async (executorId) => ({ ...base, executorId })),
		});
		const row = rowFor(remoteId);
		const management = await waitFor(() =>
			within(row).getByRole<HTMLButtonElement>('switch', {
				name: 'Allow executor management for Worker',
			}),
		);
		await fireEvent.click(management);
		expect(management.getAttribute('aria-checked')).toBe('true');
		await waitFor(() => expect(onDirty).toHaveBeenLastCalledWith(true));
		await fireEvent.click(within(row).getByRole('button', { name: 'Cancel' }));
		await waitFor(() => expect(management.getAttribute('aria-checked')).toBe('false'));
		await waitFor(() => expect(onDirty).toHaveBeenLastCalledWith(false));
		await waitFor(() =>
			expect(document.activeElement).toBe(
				within(row).getByRole('button', { name: 'Edit CLI rules for Worker' }),
			),
		);
	});
});
