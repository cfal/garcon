import { createContext } from 'svelte';
import type { ScriptResultContent } from '$shared/chat-types';
import type { AppShellStore } from '$lib/stores/app-shell.svelte';
import type { ExecutorsStore } from '$lib/executors/executors-store.svelte';
import type { ScriptPolicyTarget } from './script-policy-session.svelte.js';

export interface ScriptPermissionRuleScope {
	readonly target: ScriptPolicyTarget;
	readonly ownershipBoundaryOrdinal: number;
}

interface RegisteredScriptPermissionRuleOpener extends ScriptPermissionRuleScope {
	readonly open: (origin: HTMLElement) => void;
}

export interface ScriptPermissionDenialExecutorDestination {
	readonly executorId: string;
	readonly label: string;
}

type ScriptResultDenialRow = Pick<ScriptResultContent, 'requestViewId' | 'requestOrdinal'>;

export function scriptPermissionDenialPanelChatId(element: Element | null): string | null {
	const panel = element?.closest<HTMLElement>('[data-conversation-panel-chat-id]');
	return panel?.getAttribute('data-conversation-panel-chat-id') ?? null;
}

export function sameScriptPolicyTarget(
	left: ScriptPolicyTarget | null | undefined,
	right: ScriptPolicyTarget,
): boolean {
	return (
		left !== null &&
		left !== undefined &&
		left.chatId === right.chatId &&
		left.transcriptViewId === right.transcriptViewId &&
		left.agentOwnershipEpoch === right.agentOwnershipEpoch
	);
}

export class ScriptPermissionDenialNavigationController {
	#appShell: Pick<AppShellStore, 'openSettings'>;
	#executors: Pick<ExecutorsStore, 'get'>;
	#ruleOpener = $state.raw<RegisteredScriptPermissionRuleOpener | null>(null);

	constructor(dependencies: {
		appShell: Pick<AppShellStore, 'openSettings'>;
		executors: Pick<ExecutorsStore, 'get'>;
	}) {
		this.#appShell = dependencies.appShell;
		this.#executors = dependencies.executors;
	}

	registerRuleOpener(
		scope: ScriptPermissionRuleScope,
		open: (origin: HTMLElement) => void,
	): () => void {
		const entry: RegisteredScriptPermissionRuleOpener = {
			target: scope.target,
			ownershipBoundaryOrdinal: scope.ownershipBoundaryOrdinal,
			open,
		};
		this.#ruleOpener = entry;
		return () => {
			if (this.#ruleOpener === entry) this.#ruleOpener = null;
		};
	}

	ruleScopeMatches(content: ScriptResultDenialRow, panelChatId: string | null): boolean {
		const entry = this.#ruleOpener;
		return (
			entry !== null &&
			panelChatId !== null &&
			entry.target.chatId === panelChatId &&
			entry.target.transcriptViewId === content.requestViewId &&
			content.requestOrdinal >= entry.ownershipBoundaryOrdinal
		);
	}

	openRule(content: ScriptResultDenialRow, origin: HTMLElement): void {
		const entry = this.#ruleOpener;
		if (!entry || !this.ruleScopeMatches(content, scriptPermissionDenialPanelChatId(origin))) {
			return;
		}
		entry.open(origin);
	}

	executorDestination(
		executorId: string | undefined,
	): ScriptPermissionDenialExecutorDestination | null {
		if (!executorId) return null;
		const executor = this.#executors.get(executorId);
		if (!executor || executor.id !== executorId) return null;
		return { executorId: executor.id, label: executor.label };
	}

	openScriptPermissions(): void {
		this.#appShell.openSettings('permissions', { section: 'scripts' });
	}

	openExecutorPermissions(executorId: string | undefined): void {
		const destination = this.executorDestination(executorId);
		if (!destination) return;
		this.#appShell.openSettings('permissions', {
			section: 'executors',
			executorId: destination.executorId,
		});
	}
}

export const [
	getScriptPermissionDenialNavigation,
	setScriptPermissionDenialNavigation,
	hasScriptPermissionDenialNavigation,
] = createContext<ScriptPermissionDenialNavigationController>();
