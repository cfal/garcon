import { afterEach, describe, expect, it, vi } from 'vitest';
import type { AppShellStore } from '$lib/stores/app-shell.svelte';
import { ExecutorsStore } from '$lib/executors/executors-store.svelte.js';
import { localExecutor, remoteExecutor } from '$lib/executors/__tests__/fixtures';
import {
	ScriptPermissionDenialNavigationController,
	sameScriptPolicyTarget,
	scriptPermissionDenialPanelChatId,
	type ScriptPermissionRuleScope,
} from '../script-permission-denial-navigation.svelte.js';
import type { ScriptPolicyTarget } from '../script-policy-session.svelte.js';

const VIEW = '3502b645-222b-49d2-ac39-1c91f9fb1174';
const OTHER_VIEW = '11111111-1111-4111-8111-111111111111';
const target: ScriptPolicyTarget = {
	chatId: 'chat-1',
	transcriptViewId: VIEW,
	agentOwnershipEpoch: 'epoch-1',
};
const row = { requestViewId: VIEW, requestOrdinal: 6 };

function setup() {
	const openSettings = vi.fn();
	const appShell = { openSettings } satisfies Pick<AppShellStore, 'openSettings'>;
	const executors = new ExecutorsStore();
	executors.applySnapshot([localExecutor, remoteExecutor]);
	const navigation = new ScriptPermissionDenialNavigationController({ appShell, executors });
	return { navigation, executors, openSettings };
}

function panelOrigin(chatId: string): HTMLButtonElement {
	const panel = document.createElement('div');
	panel.dataset.conversationPanelChatId = chatId;
	const button = document.createElement('button');
	button.type = 'button';
	panel.append(button);
	document.body.append(panel);
	return button;
}

afterEach(() => {
	document.body.replaceChildren();
});

describe('ScriptPermissionDenialNavigationController', () => {
	it('opens master script settings and captured executor settings only', () => {
		const { navigation, executors, openSettings } = setup();

		navigation.openScriptPermissions();
		expect(openSettings).toHaveBeenLastCalledWith('permissions', { section: 'scripts' });

		expect(navigation.executorDestination(remoteExecutor.id)).toEqual({
			executorId: remoteExecutor.id,
			label: 'Worker',
		});
		expect(navigation.executorDestination('local')).toEqual({
			executorId: 'local',
			label: 'Local',
		});
		expect(navigation.executorDestination(undefined)).toBeNull();

		navigation.openExecutorPermissions(remoteExecutor.id);
		expect(openSettings).toHaveBeenLastCalledWith('permissions', {
			section: 'executors',
			executorId: remoteExecutor.id,
		});
		navigation.openExecutorPermissions('local');
		expect(openSettings).toHaveBeenLastCalledWith('permissions', {
			section: 'executors',
			executorId: 'local',
		});

		openSettings.mockClear();
		expect(navigation.executorDestination(OTHER_VIEW)).toBeNull();
		navigation.openExecutorPermissions(undefined);
		navigation.openExecutorPermissions(OTHER_VIEW);
		expect(openSettings).not.toHaveBeenCalled();

		executors.applySnapshot([localExecutor]);
		expect(navigation.executorDestination(remoteExecutor.id)).toBeNull();
		navigation.openExecutorPermissions(remoteExecutor.id);
		expect(openSettings).not.toHaveBeenCalled();
	});

	it('matches the rule editor only for the captured chat, view and ownership segment', () => {
		const { navigation } = setup();
		const open = vi.fn();
		const scope: ScriptPermissionRuleScope = { target, ownershipBoundaryOrdinal: 5 };
		const cleanup = navigation.registerRuleOpener(scope, open);

		expect(navigation.ruleScopeMatches(row, 'chat-1')).toBe(true);
		expect(navigation.ruleScopeMatches({ ...row, requestOrdinal: 5 }, 'chat-1')).toBe(true);
		expect(navigation.ruleScopeMatches({ ...row, requestOrdinal: 4 }, 'chat-1')).toBe(false);
		expect(navigation.ruleScopeMatches({ ...row, requestViewId: OTHER_VIEW }, 'chat-1')).toBe(
			false,
		);
		expect(navigation.ruleScopeMatches(row, 'chat-2')).toBe(false);
		expect(navigation.ruleScopeMatches(row, null)).toBe(false);

		cleanup();
		expect(navigation.ruleScopeMatches(row, 'chat-1')).toBe(false);

		const replacement = vi.fn();
		const cleanupFirst = navigation.registerRuleOpener(scope, open);
		const cleanupSecond = navigation.registerRuleOpener(
			{ target: { ...target, chatId: 'chat-2' }, ownershipBoundaryOrdinal: 1 },
			replacement,
		);
		cleanupFirst();
		expect(navigation.ruleScopeMatches(row, 'chat-1')).toBe(false);
		expect(navigation.ruleScopeMatches(row, 'chat-2')).toBe(true);
		cleanupSecond();
		expect(navigation.ruleScopeMatches(row, 'chat-2')).toBe(false);
	});

	it('opens the rule editor only from a matching row inside the captured chat panel', () => {
		const { navigation } = setup();
		const open = vi.fn();
		const cleanup = navigation.registerRuleOpener({ target, ownershipBoundaryOrdinal: 5 }, open);

		const matchingOrigin = panelOrigin('chat-1');
		navigation.openRule(row, matchingOrigin);
		expect(open).toHaveBeenCalledOnce();
		expect(open).toHaveBeenCalledWith(matchingOrigin);

		open.mockClear();
		navigation.openRule(row, panelOrigin('chat-2'));
		navigation.openRule({ ...row, requestOrdinal: 4 }, matchingOrigin);
		navigation.openRule({ ...row, requestViewId: OTHER_VIEW }, matchingOrigin);
		expect(open).not.toHaveBeenCalled();

		const staleOrigin = panelOrigin('chat-1');
		cleanup();
		navigation.openRule(row, staleOrigin);
		expect(open).not.toHaveBeenCalled();
	});

	it('compares policy targets by identity fields and finds the owning panel element', () => {
		expect(sameScriptPolicyTarget(target, { ...target })).toBe(true);
		expect(sameScriptPolicyTarget({ ...target, chatId: 'chat-2' }, target)).toBe(false);
		expect(sameScriptPolicyTarget({ ...target, transcriptViewId: null }, target)).toBe(false);
		expect(sameScriptPolicyTarget({ ...target, agentOwnershipEpoch: 'epoch-2' }, target)).toBe(
			false,
		);
		expect(sameScriptPolicyTarget(null, target)).toBe(false);

		const origin = panelOrigin('chat-1');
		expect(scriptPermissionDenialPanelChatId(origin)).toBe('chat-1');
		expect(scriptPermissionDenialPanelChatId(null)).toBeNull();
	});
});
