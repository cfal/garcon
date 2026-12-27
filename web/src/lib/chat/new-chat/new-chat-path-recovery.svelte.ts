import { untrack } from 'svelte';
import { getWs } from '$lib/context';
import type { NewChatFormState } from './new-chat-form-state.svelte.js';

export function getOptionalWsLastConnectedAt(): (() => number | null) | undefined {
	try {
		const ws = getWs();
		return () => ws.connectionStatus.lastConnectedAt;
	} catch {
		return undefined;
	}
}

export function mountPathValidationRecovery(
	getForm: () => NewChatFormState,
	getWsLastConnectedAt?: () => number | null,
): () => void {
	const controller = new AbortController();
	const retryPath = () => {
		const form = getForm();
		if (form.validationStatus === 'error' && form.executorReady) form.retryPathValidation();
	};
	window.addEventListener('online', retryPath, { signal: controller.signal });
	document.addEventListener('visibilitychange', () => {
		if (document.visibilityState === 'visible') retryPath();
	}, { signal: controller.signal });
	const destroy = getWsLastConnectedAt && $effect.root(() => {
		let previous = getWsLastConnectedAt();
		$effect(() => {
			const connectedAt = getWsLastConnectedAt();
			if (connectedAt === previous) return;
			previous = connectedAt;
			if (connectedAt != null) untrack(retryPath);
		});
	});
	return () => {
		controller.abort();
		destroy?.();
	};
}

export function newChatPathFeedback(form: NewChatFormState) {
	return {
		class: '-mt-1',
		error: form.validationError,
		onRetry: () => form.retryPathValidation(),
		worktree: form.gitAvailable && form.gitRepoStatus === 'git'
			? { disabled: form.isUpdatingPinnedPath, onOpen: () => void form.worktreePicker.open() }
			: undefined,
	};
}
