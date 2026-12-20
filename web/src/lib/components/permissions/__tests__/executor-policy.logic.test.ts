import { expect, it } from 'vitest';
import {
	cliPreset,
	scriptPreset,
	type WorkspaceScriptPolicySnapshot,
} from '$shared/script-permissions';
import { draftFor, workspaceRequest } from '../executor-policy';

const workspace: WorkspaceScriptPolicySnapshot = {
	policyRevision: 'revision',
	localScript: { scope: 'this-executor', rules: scriptPreset('standard') },
	initialScript: { scope: 'this-executor', rules: scriptPreset('read-only') },
	initialCli: { scope: 'this-executor', rules: cliPreset('off') },
};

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
			scriptPreset: 'read-only',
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
	expect(draftFor(workspace, false).scriptPreset).toBe('standard');
});
