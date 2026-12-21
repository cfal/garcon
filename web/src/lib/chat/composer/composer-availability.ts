import type { ProjectTarget, ProjectUnavailableReason } from '$shared/project-resolution';
import type { ModelCatalogStore } from '$lib/agents/model-catalog-store.svelte.js';
import type { ExecutorsStore } from '$lib/executors/executors-store.svelte.js';
import {
	resolveExecutorAvailabilityNotice,
	type ExecutorAvailabilityNotice,
} from '$lib/executors/executor-service-notice.js';
import type { ProjectResolutionSnapshot } from '$lib/workspace/project-resolution-store.svelte.js';

export interface MissingSessionNotice {
	readonly kind: 'session-missing';
	readonly retry: () => void;
	readonly recover?: () => void;
}

export type ComposerAvailabilityNotice =
	| MissingSessionNotice
	| ExecutorAvailabilityNotice
	| {
			readonly kind: 'project-unavailable';
			readonly projectPath: string;
			readonly reason?: ProjectUnavailableReason;
			readonly requestError?: string;
	  }
	| { readonly kind: 'catalog-failed'; readonly message: string }
	| { readonly kind: 'provider-unavailable' };

export interface ComposerAvailabilityNoticePresentation {
	readonly chatId: string;
	readonly notice: ComposerAvailabilityNotice;
	readonly onRetryProject: () => void;
	readonly onChooseProjectFolder?: () => void;
	readonly onRetryCatalog: () => void;
}

export interface ComposerAvailabilityInput {
	readonly executorId: string;
	readonly executors: Pick<ExecutorsStore, 'isReady' | 'hasSnapshot' | 'get' | 'label'>;
	readonly projectTarget: ProjectTarget | null;
	readonly projectResolution: ProjectResolutionSnapshot;
	readonly catalog: Pick<ModelCatalogStore, 'isValidated' | 'error'>;
	readonly providerAvailable: boolean;
}

export function resolveComposerAvailabilityNotice(
	input: ComposerAvailabilityInput,
): ComposerAvailabilityNotice | null {
	const { executorId, executors, projectTarget, projectResolution, catalog } = input;
	const executorNotice = resolveExecutorAvailabilityNotice(executors, executorId);
	if (executorNotice) return executorNotice;
	if (projectTarget && projectResolution.kind === 'unavailable') {
		return {
			kind: 'project-unavailable',
			projectPath: projectTarget.projectPath,
			reason: projectResolution.reason,
		};
	}
	if (projectTarget && projectResolution.kind === 'request-failed') {
		return {
			kind: 'project-unavailable',
			projectPath: projectTarget.projectPath,
			requestError: projectResolution.message,
		};
	}
	if (catalog.error) return { kind: 'catalog-failed', message: catalog.error };
	if (catalog.isValidated && !input.providerAvailable) return { kind: 'provider-unavailable' };
	return null;
}
