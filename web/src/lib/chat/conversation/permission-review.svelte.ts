import type { ResolvedModelSelection } from '$shared/start-selection';
import { resolveProject } from '$lib/api/project-resolution.js';
import { ApiError } from '$lib/api/client.js';
import * as m from '$lib/paraglide/messages.js';
import { effectiveExecutorId } from '$shared/executors';
import { isRecord, stableJsonStringify } from '$shared/json';
import type { PermissionMode } from '$shared/chat-modes';
import {
	parsePermissionReview,
	type PermissionConfirmation,
	type PermissionDestination,
	type PermissionReview,
} from '$shared/permission-review';

export type CatalogLookup = (executorId: string) => {
	isValidated: boolean;
	selectionFor?(agentId: string, model: string, endpoint: string): ResolvedModelSelection | null;
	apiProviderCatalog: readonly { id: string; revision: number }[];
};

type Selection = Partial<Omit<PermissionDestination, 'executorId' | 'model' | 'permissionMode'>> & {
	executorId?: string | null;
	model?: string | null;
	permissionMode?: PermissionMode | null;
};

export function inheritLocation(selection: Selection, previous: Selection) {
	return {
		...selection,
		executorId: selection.executorId ?? previous.executorId,
		projectPath: selection.projectPath ?? previous.projectPath,
	};
}

export function permissionSource(
	selection: Selection,
	catalog?: CatalogLookup,
): PermissionDestination | null {
	const { agentId, projectPath, model, permissionMode } = selection;
	if (!agentId || !projectPath || model === undefined || !permissionMode) return null;
	const executorId = effectiveExecutorId(selection.executorId);
	const apiProviderId = selection.apiProviderId ?? null;
	const modelEndpointId = selection.modelEndpointId ?? null;
	const modelProtocol = selection.modelProtocol ?? null;
	if (apiProviderId ? !modelEndpointId || !modelProtocol : modelEndpointId || modelProtocol)
		return null;
	const models = apiProviderId ? catalog?.(executorId) : undefined;
	const provider =
		models?.isValidated && models.apiProviderCatalog.find((item) => item.id === apiProviderId);
	if (provider && (!Number.isSafeInteger(provider.revision) || provider.revision < 1)) return null;
	return {
		agentId,
		executorId,
		projectPath,
		model: model ?? '',
		permissionMode,
		apiProviderId,
		modelEndpointId,
		modelProtocol,
		providerRevision: provider ? provider.revision : null,
	};
}

export function permissionDestination(
	selection: Selection,
	catalog?: CatalogLookup,
): PermissionDestination | null {
	const destination = permissionSource(selection, catalog);
	if (!destination?.apiProviderId) return destination;
	const { executorId, agentId, model, modelEndpointId, apiProviderId, modelProtocol } = destination;
	if (!model || !modelEndpointId || destination.providerRevision === null) return null;
	const resolved = catalog?.(executorId).selectionFor?.(agentId, model, modelEndpointId);
	return resolved?.model === model &&
		resolved.apiProviderId === apiProviderId &&
		resolved.modelEndpointId === modelEndpointId &&
		resolved.modelProtocol === modelProtocol
		? destination
		: null;
}

export function isPermissionReviewCancelled(error: unknown): boolean {
	return error instanceof ApiError && error.errorCode === 'PERMISSION_REVIEW_CANCELLED';
}

export interface ReviewIntent {
	expected: PermissionConfirmation;
	current(): boolean;
	deliberate?: boolean;
	unavailableSource?: boolean;
	changeMode?: boolean;
}

async function resolvedTargetMatches(
	expected: PermissionConfirmation,
	actual: PermissionConfirmation,
) {
	const { target } = expected;
	if (
		stableJsonStringify({
			...expected,
			target: { ...target, projectPath: actual.target.projectPath },
		}) !== stableJsonStringify(actual)
	)
		return false;
	const result = await resolveProject(
		{
			kind: 'path',
			executorId: target.executorId,
			projectPath: target.projectPath,
		},
		new AbortController().signal,
	).catch(() => null);
	return (
		result?.resolution.kind === 'available' &&
		result.resolution.effectiveProjectKey === actual.target.projectPath
	);
}

export class PermissionReviews {
	#generation = 0;

	invalidate(): void {
		this.#generation++;
		this.choose(null);
	}

	prompt = $state.raw<{ review: PermissionReview; alternatives: PermissionMode[] } | null>(null);
	#resolve?: (mode: PermissionMode | null) => void;

	choose(mode: PermissionMode | null): void {
		const resolve = this.#resolve;
		this.#resolve = undefined;
		this.prompt = null;
		resolve?.(mode);
	}

	async submit<T>(
		intent: ReviewIntent | null,
		send: (confirmation?: PermissionConfirmation, mode?: PermissionMode) => Promise<T>,
	): Promise<T> {
		const stale = () => new ApiError(409, m.chat_review_changed(), 'STALE_CHAT_OWNERSHIP');
		if (
			intent?.deliberate &&
			!intent.unavailableSource &&
			intent.expected.target.projectPath === intent.expected.source.projectPath
		) {
			if (!intent.current()) throw stale();
			return send(intent.expected);
		}
		const generation = this.#generation;
		try {
			return await send();
		} catch (error) {
			if (
				!(error instanceof ApiError) ||
				error.status !== 409 ||
				error.errorCode !== 'PERMISSION_REVIEW_REQUIRED'
			)
				throw error;
			const cancelled = () =>
				new ApiError(409, m.chat_review_cancelled(), 'PERMISSION_REVIEW_CANCELLED');
			if (generation !== this.#generation) throw cancelled();
			const review = parsePermissionReview(
				isRecord(error.payload) ? error.payload.permissionReview : null,
			);
			if (!review || !intent) throw stale();
			const current = () => generation === this.#generation && intent.current();
			if (!current()) throw stale();
			const { confirmation, supportedModes } = review;
			if (
				intent.unavailableSource &&
				confirmation.source.providerRevision !== null &&
				confirmation.source.providerRevision < 1
			)
				throw stale();
			const expected = intent.unavailableSource
				? {
						...intent.expected,
						source: {
							...intent.expected.source,
							providerRevision: confirmation.source.providerRevision,
						},
					}
				: intent.expected;
			const exact = stableJsonStringify(confirmation) === stableJsonStringify(expected);
			if (
				!exact &&
				(expected.operation === 'settings' ||
					!(await resolvedTargetMatches(expected, confirmation)) ||
					!current())
			)
				throw stale();
			const proposed = confirmation.target.permissionMode;
			if (!supportedModes.includes(proposed) || this.prompt) throw stale();
			const alternatives = intent.changeMode
				? supportedModes.filter(
						(mode) =>
							mode !== proposed &&
							(mode === 'plan' ||
								(mode === 'default' && proposed !== 'plan') ||
								(mode === 'acceptEdits' &&
									(proposed === 'manualBypass' || proposed === 'bypassPermissions'))),
					)
				: [];
			const deliberate = exact && !intent.unavailableSource && intent.deliberate;
			const choice = deliberate
				? proposed
				: await new Promise<PermissionMode | null>((resolve) => {
						this.#resolve = resolve;
						this.prompt = { review, alternatives };
					});
			if (!choice) throw cancelled();
			if (!current()) throw stale();
			if (choice === proposed) return send(confirmation);
			if (!alternatives.includes(choice)) throw stale();
			return send(
				{ ...confirmation, target: { ...confirmation.target, permissionMode: choice } },
				choice,
			);
		}
	}
}

export function changeIntent(
	operation: 'settings' | 'project' | 'permission',
	chat: Selection & { id: string; agentOwnershipEpoch: string | null },
	patch: Selection,
	catalog: CatalogLookup | undefined,
	current: () => Selection | undefined,
): ReviewIntent | null {
	const storedMove =
		operation === 'project' &&
		chat.permissionMode !== 'manualBypass' &&
		chat.permissionMode !== 'bypassPermissions';
	const describeSource =
		operation === 'settings' || storedMove ? permissionSource : permissionDestination;
	const describeTarget = storedMove ? permissionSource : permissionDestination;
	const source = describeSource(chat, catalog);
	const target = describeTarget({ ...chat, ...patch }, catalog);
	const { id: chatId, agentOwnershipEpoch } = chat;
	if (!source || !target || !agentOwnershipEpoch) return null;
	if (
		operation === 'permission' &&
		(!patch.permissionMode ||
			stableJsonStringify({ ...source, permissionMode: patch.permissionMode }) !==
				stableJsonStringify(target))
	)
		return null;
	return {
		expected: {
			operation: operation === 'permission' ? 'settings' : operation,
			chatId,
			agentOwnershipEpoch,
			source,
			target,
			requestId: null,
		},
		deliberate: operation === 'permission',
		unavailableSource: Boolean(source.apiProviderId) && source.providerRevision === null,
		changeMode: operation !== 'permission',
		current: () => {
			const live = current();
			return (
				!!live &&
				stableJsonStringify(describeTarget(live, catalog)) ===
					stableJsonStringify(operation === 'project' ? source : target) &&
				stableJsonStringify(describeSource(source, catalog)) === stableJsonStringify(source) &&
				stableJsonStringify(describeTarget(target, catalog)) === stableJsonStringify(target)
			);
		},
	};
}
