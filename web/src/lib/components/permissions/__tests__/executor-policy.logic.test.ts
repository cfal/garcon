import { describe, expect, it } from 'vitest';
import {
	CLI_PERMISSION_KEYS,
	CLI_PRESETS,
	SCRIPT_PRESETS,
	cliPreset,
	scriptPreset,
	type CliPermissionKey,
	type CliPermissionValue,
	type ExecutorScriptPolicySnapshot,
	type SetExecutorScriptPermissionsRequest,
	type WorkspaceScriptPolicySnapshot,
} from '$shared/script-permissions';
import { draftFor, matchingCliPreset, remoteRequest, workspaceRequest } from '../executor-policy';

const workspace: WorkspaceScriptPolicySnapshot = {
	policyRevision: 'revision',
	localScript: { scope: 'this-executor', rules: scriptPreset('privileged') },
	initialScript: { scope: 'this-executor', rules: scriptPreset('privileged') },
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
		expect(draftFor(workspace, false).scriptPreset).toBe('privileged');
		expect(draftFor(workspace, true).scriptPreset).toBe('privileged');
		expect(draftFor(workspace, true).cliPreset).toBe('off');
	});

	it.each(['off', 'read-only', 'standard'] as const)(
		'keeps an explicitly saved %s Script preset and leaves Local untouched',
		(preset) => {
			const changed = {
				...workspace,
				initialScript: { scope: 'direct' as const, rules: scriptPreset(preset) },
			};
			expect(draftFor(changed, true)).toMatchObject({
				scriptPreset: preset,
				script: changed.initialScript,
			});
			expect(draftFor(changed, false).scriptPreset).toBe('privileged');
		},
	);

	it('shows Custom when a saved rule leaves its preset', () => {
		const rules = { ...scriptPreset('privileged'), delete_chat: 'deny' as const };
		const saved = {
			...workspace,
			initialScript: { scope: 'this-executor' as const, rules },
		};
		expect(draftFor(saved, true).scriptPreset).toBeUndefined();
		expect(SCRIPT_PRESETS).toEqual(['off', 'read-only', 'standard', 'privileged']);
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
				scriptPreset: 'privileged',
				script: { scope: 'direct' },
			});
		},
	);

	it('keeps new executor defaults intact when Local is customized', () => {
		const draft = draftFor(workspace, false);
		draft.script.rules.chat_id = 'deny';
		const request = workspaceRequest(workspace, false, draft);
		expect(request.initialScript).toEqual(workspace.initialScript);
		expect(request.initialCli).toEqual(workspace.initialCli);
		expect(draftFor(request, false).scriptPreset).toBeUndefined();
		expect(draftFor(workspace, false).scriptPreset).toBe('privileged');
	});
});
