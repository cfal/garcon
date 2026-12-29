import { describe, expect, it } from 'vitest';
import {
	CLI_PERMISSION_KEYS,
	CLI_PRESETS,
	SCRIPT_PERMISSION_KEYS,
	SCRIPT_PRESETS,
	cliPreset,
	scriptPreset,
	type CliPermissionKey,
	type CliPermissionValue,
	type ExecutorScriptPolicySnapshot,
	type SetExecutorScriptPermissionsRequest,
	type WorkspaceScriptPolicySnapshot,
} from '$shared/script-permissions';
import {
	draftFor,
	matchingCliPreset,
	remoteRequest,
	selectScriptPreset,
	workspaceRequest,
	updateScriptRule,
} from '../executor-policy';
import { scriptLimitPreset, scriptLimitRules } from '$lib/permissions/script-limit';

import { scriptGroups } from '../rule-labels';

it('shows each script permission exactly once', () => {
	expect(scriptGroups.flatMap((group) => group.keys).sort()).toEqual([...SCRIPT_PERMISSION_KEYS].sort());
});

const workspace: WorkspaceScriptPolicySnapshot = {
	policyRevision: 'revision',
	localScript: { scope: 'this-executor', limit: 'privileged' },
	initialScript: { scope: 'this-executor', limit: 'privileged' },
	initialCli: { scope: 'this-executor', rules: cliPreset('off') },
};

function executor(
	rules: Record<CliPermissionKey, CliPermissionValue>,
	management = false,
): ExecutorScriptPolicySnapshot {
	return {
		executorId: '00000000-0000-4000-8000-000000000001',
		policyRevision: 'revision',
		script: workspace.initialScript,
		cliPermissions: { mode: 'custom', scope: 'this-executor', rules },
		effectiveCliPermissions: { rules, scope: 'this-executor', allowsManagement: management },
		allowExecutorManagement: management,
	};
}

function saved(request: SetExecutorScriptPermissionsRequest): ExecutorScriptPolicySnapshot {
	const cliPermissions = request.cliPermissions;
	if (cliPermissions.mode !== 'custom') throw new Error('Expected custom CLI rules');
	return {
		...request,
		executorId: '00000000-0000-4000-8000-000000000001',
		effectiveCliPermissions: {
			rules: cliPermissions.rules as Record<CliPermissionKey, CliPermissionValue>,
			scope: cliPermissions.scope ?? 'this-executor',
			allowsManagement: request.allowExecutorManagement,
		},
	};
}

describe('Script preset display', () => {
	it('shows Privileged for the built-in Local and initial defaults', () => {
		expect(scriptLimitPreset(draftFor(workspace, false).script.limit)).toBe('privileged');
		expect(scriptLimitPreset(draftFor(workspace, true).script.limit)).toBe('privileged');
		expect(draftFor(workspace, true).cliPreset).toBe('off');
	});

	it.each(['off', 'read-only', 'standard'] as const)(
		'keeps an explicitly saved %s Script preset by name and leaves Local untouched',
		(preset) => {
			const changed = {
				...workspace,
				initialScript: { scope: 'direct' as const, limit: preset },
			};
			const draft = draftFor(changed, true);
			expect(draft.script).toEqual(changed.initialScript);
			expect(scriptLimitPreset(draft.script.limit)).toBe(preset);
			expect(workspaceRequest(changed, true, draft).initialScript).toEqual(changed.initialScript);
			expect(scriptLimitPreset(draftFor(changed, false).script.limit)).toBe('privileged');
		},
	);

	it('shows Off for a saved Off limit with its scope and CLI rules kept', () => {
		const savedOff = {
			...workspace,
			localScript: { scope: 'direct' as const, limit: 'off' as const },
			initialCli: { scope: 'this-executor' as const, rules: cliPreset('read-only') },
		};
		const draft = draftFor(savedOff, false);
		expect(draft.script).toEqual({ scope: 'direct', limit: 'off' });
		expect(draft.cliRules).toEqual(cliPreset('read-only'));
		expect(draft.cliScope).toBe('this-executor');
		const picked = { ...draft, script: selectScriptPreset(draft.script, 'standard') };
		expect(workspaceRequest(savedOff, false, picked).localScript).toEqual({
			scope: 'direct',
			limit: 'standard',
		});
		expect(SCRIPT_PRESETS).toEqual(['off', 'read-only', 'standard', 'privileged']);
	});

	it('switches from a preset to Custom rules starting from the values shown before', () => {
		const draft = draftFor(workspace, true);
		draft.script = selectScriptPreset(draft.script, 'standard');
		const custom = updateScriptRule(draft.script, 'delete_child_chat', 'deny');
		expect(custom.limit).toEqual({
			rules: { ...scriptPreset('standard'), delete_child_chat: 'deny' },
		});
		expect(scriptLimitPreset(custom.limit)).toBe('custom');
		expect(SCRIPT_PRESETS).not.toContainEqual(custom.limit);

		const sparse = updateScriptRule(
			{ scope: 'this-executor', limit: { rules: { read_chats: 'allow' } } },
			'send_message',
			'allow',
		);
		expect(sparse.limit).toEqual({
			rules: { ...scriptPreset('off'), read_chats: 'allow', send_message: 'allow' },
		});
		expect(Object.keys(scriptLimitRules(custom.limit))).toEqual([...SCRIPT_PERMISSION_KEYS]);
	});

	it('stores a chosen preset name directly from Custom rules', () => {
		const draft = draftFor(workspace, true);
		draft.script = updateScriptRule(draft.script, 'read_chats', 'deny');
		draft.script = selectScriptPreset(draft.script, 'privileged');
		expect(draft.script.limit).toBe('privileged');
		expect(remoteRequest('revision', draft).script).toEqual({
			scope: 'this-executor',
			limit: 'privileged',
		});
	});
});

describe('CLI preset display', () => {
	it.each(CLI_PRESETS)('shows the saved %s preset again after a round trip', (preset) => {
		const draft = draftFor(executor(cliPreset(preset)), false);
		expect(draft.cliPreset).toBe(preset);
		expect(draftFor(saved(remoteRequest('revision', draft)), false)).toMatchObject({
			cliPreset: preset,
			cliRules: cliPreset(preset),
			management: false,
		});
	});

	it('keeps Admin and Privileged apart by workspace maintenance alone', () => {
		const admin = draftFor(executor(cliPreset('admin')), false);
		const privileged = draftFor(executor(cliPreset('privileged')), false);
		expect(admin.cliPreset).toBe('admin');
		expect(privileged.cliPreset).toBe('privileged');
		expect(admin.cliRules.maintenance).toBe('allow');
		expect(privileged.cliRules.maintenance).toBe('deny');
		expect(
			CLI_PERMISSION_KEYS.filter((key) => admin.cliRules[key] !== privileged.cliRules[key]),
		).toEqual(['maintenance']);
		expect(privileged.cliRules.workspace_read).toBe('deny');
		expect(remoteRequest('revision', privileged).cliPermissions).toEqual({
			mode: 'custom',
			scope: 'this-executor',
			rules: cliPreset('privileged'),
		});
		expect(CLI_PRESETS).toEqual(['off', 'read-only', 'privileged', 'admin']);
	});

	it('shows Custom for Privileged rules with an administration grant', () => {
		expect(draftFor(executor(cliPreset('privileged'), true), false).cliPreset).toBeUndefined();
		expect(draftFor(executor(cliPreset('admin'), true), false).cliPreset).toBe('admin');
		expect(matchingCliPreset(cliPreset('privileged'), false)).toBe('privileged');
		expect(matchingCliPreset(cliPreset('admin'), true)).toBe('admin');
	});
});

describe('workspace drafts', () => {
	it.each([
		['this-executor', 'this-executor', 'deny'],
		['direct', 'all-executors', 'deny'],
		['all-executors', 'all-executors', 'allow'],
	] as const)(
		'round trips CLI scope %s without changing action grants',
		(scope, target, workspaceRead) => {
			const draft = draftFor(workspace, true);
			draft.cliScope = scope;
			draft.script.scope = 'direct';
			const request = workspaceRequest(workspace, true, draft);
			expect(request.initialCli).toEqual({
				scope: target,
				rules: { ...cliPreset('off'), workspace_read: workspaceRead },
			});
			expect(request.localScript).toEqual(workspace.localScript);
			expect(draftFor(request, true)).toMatchObject({
				cliScope: scope,
				cliPreset: 'off',
				script: { scope: 'direct', limit: 'privileged' },
			});
		},
	);

	it('keeps new executor defaults intact when Local is customized', () => {
		const draft = draftFor(workspace, false);
		draft.script = updateScriptRule(draft.script, 'delete_child_chat', 'deny');
		const request = workspaceRequest(workspace, false, draft);
		expect(request.initialScript).toEqual(workspace.initialScript);
		expect(request.initialCli).toEqual(workspace.initialCli);
		expect(scriptLimitPreset(draftFor(request, false).script.limit)).toBe('custom');
		expect(scriptLimitPreset(draftFor(workspace, false).script.limit)).toBe('privileged');
	});
});
