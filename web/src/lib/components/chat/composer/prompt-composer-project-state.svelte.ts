import { untrack } from 'svelte';
import type { ChatSessionRecord } from '$lib/chat/sessions/chat-session-types';
import type { ExpandPreambleResponse, PreambleExpansionContext } from '$shared/preambles';
import type { ProjectTarget } from '$shared/project-resolution';
import type {
	ProjectResolutionLease,
	ProjectResolutionSnapshot,
	ProjectResolutionStore,
} from '$lib/project-paths/project-resolution-store.svelte.js';
import * as m from '$lib/paraglide/messages.js';

interface PromptComposerProjectStateDeps {
	readonly selectedChat: ChatSessionRecord | null;
	readonly executionTarget?: { executorId: string; projectPath: string };
	readonly completionDemand: boolean;
	projectResolution: ProjectResolutionStore;
}

export interface PromptComposerSnippetContext {
	executorId: string;
	context: PreambleExpansionContext;
	chatId: string;
	projectPath: string;
}

export class PromptComposerProjectState {
	#retryLease: { key: string; lease: ProjectResolutionLease } | null = null;
	#retryFailure = $state.raw<{ key: string; snapshot: ProjectResolutionSnapshot } | null>(null);
	readonly #destroyEffects: () => void;

	constructor(private readonly deps: PromptComposerProjectStateDeps) {
		this.#destroyEffects = $effect.root(() => {
			const targetKey = $derived.by(() => {
				const target = this.target;
				return target ? this.deps.projectResolution.lifecycleKey(target) : null;
			});
			$effect(() => {
				untrack(() => {
					const key = this.#retryLease?.key ?? this.#retryFailure?.key;
					if (key && key !== targetKey) this.#releaseRetry();
				});
				if (!targetKey || !this.deps.completionDemand) return;
				const lease = untrack(() => {
					const target = this.target;
					if (!target) return null;
					const retained = this.deps.projectResolution.retain(target);
					this.#releaseRetry(false);
					void retained.resolve();
					return retained;
				});
				return lease ? () => untrack(() => lease.release()) : undefined;
			});
		});
	}

	get target(): ProjectTarget | null {
		const chat = this.deps.selectedChat;
		if (!chat?.projectPath) return null;
		const execution = this.deps.executionTarget;
		if (
			execution &&
			(execution.executorId !== (chat.executorId ?? 'local') || execution.projectPath !== chat.projectPath)
		) {
			return { kind: 'path', ...execution };
		}
		return chat.status === 'draft'
			? { kind: 'path', executorId: chat.executorId, projectPath: chat.projectPath }
			: { kind: 'chat', chatId: chat.id, executorId: chat.executorId, projectPath: chat.projectPath };
	}

	get snapshot(): ProjectResolutionSnapshot {
		const target = this.target;
		return target ? this.deps.projectResolution.snapshotFor(target) : { kind: 'unchecked' };
	}

	get snippetInteractionKey(): string {
		const chat = this.deps.selectedChat;
		const execution = this.deps.executionTarget;
		return chat ? [chat.id, chat.status, execution?.executorId ?? chat.executorId,
			execution?.projectPath || chat.projectPath].join('\u0000') : '';
	}

	get completionProjectPath(): string {
		return this.snapshot.kind === 'available' ? (this.target?.projectPath ?? '') : '';
	}

	get noticeSnapshot(): ProjectResolutionSnapshot {
		const snapshot = this.snapshot;
		const target = this.target;
		if (snapshot.kind === 'resolving' && target && this.#retryFailure?.key === this.deps.projectResolution.lifecycleKey(target)) {
			return this.#retryFailure.snapshot;
		}
		return snapshot;
	}

	retry(): void {
		const target = this.target;
		if (!target) return;
		const key = this.deps.projectResolution.lifecycleKey(target);
		const snapshot = this.noticeSnapshot;
		const failure = snapshot.kind === 'unavailable' || snapshot.kind === 'request-failed'
			? { key, snapshot }
			: null;
		if (this.#retryLease?.key !== key) {
			const lease = this.deps.projectResolution.retain(target);
			this.#releaseRetry();
			this.#retryLease = { key, lease };
		}
		this.#retryFailure = failure;
		void this.#retryLease.lease.retry().finally(() => {
			if (this.#retryFailure === failure) this.#retryFailure = null;
		});
	}

	#releaseRetry(clearFailure = true): void {
		if (clearFailure) this.#retryFailure = null;
		this.#retryLease?.lease.release();
		this.#retryLease = null;
	}

	matchesSnippetContext(
		operation: PromptComposerSnippetContext,
		response: Pick<ExpandPreambleResponse, 'contextExecutorId' | 'contextProjectPath'>,
	): boolean {
		return (
			this.deps.selectedChat?.id === operation.chatId &&
			this.target?.projectPath === operation.projectPath &&
			(this.target?.executorId ?? 'local') === operation.executorId &&
			response.contextExecutorId === operation.executorId &&
			response.contextProjectPath === operation.projectPath
		);
	}

	snippetContext(): PromptComposerSnippetContext {
		const chat = this.deps.selectedChat;
		const target = this.target;
		const projectPath = target?.projectPath;
		const executorId = target?.executorId ?? 'local';
		if (!chat || !target || !projectPath?.trim()) {
			throw new Error(m.chat_new_chat_errors_project_path_required());
		}
		return {
			executorId,
			context:
				target.kind === 'path'
					? { type: 'new-chat', chatId: chat.id, executorId, projectPath }
					: { type: 'chat', chatId: chat.id },
			chatId: chat.id,
			projectPath,
		};
	}

	destroy(): void {
		this.#destroyEffects();
		this.#releaseRetry();
	}
}
