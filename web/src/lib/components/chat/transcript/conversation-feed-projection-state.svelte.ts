import { ThinkingMessage, ToolResultMessage, parseGarconScriptResultContent } from '$shared/chat-types';
import type { ChatDisplayRow } from '$lib/chat/transcript/active-transcript-state.svelte.js';
import {
	conversationFeedEndBehavior,
	conversationFeedMutationKindsSince,
	type ConversationFeedMutationClock,
	type ConversationFeedMutationKind,
} from '$lib/chat/transcript/conversation-feed-mutations.js';
import {
	ConversationFeedRenderModelController,
	type ConversationFeedRenderModelReconciliation,
} from '$lib/chat/transcript/conversation-feed-render-model.js';
import {
	conversationFeedItemLayout,
	filterHiddenToolRenderItems,
	type ConversationFeedBinding,
	type ConversationFeedRenderItem,
	type ConversationFeedRenderModel,
} from '$lib/chat/transcript/conversation-feed-items.js';
import type { PendingPermissionRequest } from '$lib/types/chat';
import type { ScriptActivityPhase } from '$shared/script-permissions';
import type { BashCommandMatcher } from '$lib/chat/transcript/hidden-bash-commands.js';
import {
	buildConversationVirtualFeedModel,
	estimateConversationFeedItemSize,
	appendConversationVirtualTranscriptTail,
	appendCombinedConversationTail,
	type ConversationEarlierBoundaryMode,
	type ConversationVirtualFeedModel,
	type ToolGroupVirtualFeedItem,
} from './conversation-feed-virtual-items.js';

export interface ConversationFeedProjectionInput {
	surfaceIdentity: string;
	rows: ChatDisplayRow[];
	chatId: string;
	bindingStartOrdinal?: number;
	mutationClock: ConversationFeedMutationClock;
	hiddenToolTypes: readonly string[];
	hiddenBashCommands: BashCommandMatcher | null;
	showThinking: boolean;
	isLiveWindow: boolean;
	showRefreshError: boolean;
	earlierBoundary: ConversationEarlierBoundaryMode;
	showLaterBoundary: boolean;
	transcriptViewId: string;
	pendingPermissions: PendingPermissionRequest[];
	scriptApprovalId?: string;
	combineToolUseMessages: boolean;
	expandedToolMemberIds: ReadonlySet<string>;
	protectedVirtualKeys: readonly string[];
	scriptActivities?: ReadonlyMap<string, ScriptActivityPhase>;
}

export interface ConversationVirtualGeometrySnapshot {
	surfaceIdentity: string;
	geometryRevision: number;
	keys: readonly string[];
	estimates: readonly number[];
	measurementReset: 'none' | 'all';
	mutationKinds: ReadonlySet<ConversationFeedMutationKind>;
	endBehavior: ReturnType<typeof conversationFeedEndBehavior>;
}

export interface ConversationFeedProjection {
	renderModel: ConversationFeedRenderModel;
	model: ConversationVirtualFeedModel;
	geometry: ConversationVirtualGeometrySnapshot;
	projectedDataRevision: number;
}

function arraysEqual<T>(left: readonly T[], right: readonly T[]): boolean {
	return left.length === right.length && left.every((value, index) => value === right[index]);
}

function updatesScriptPair(items: readonly ConversationFeedRenderItem[]): boolean {
	return items.some((item) =>
		item.kind === 'message' && (
			item.message.type === 'garcon-script-update'
			|| (item.message instanceof ToolResultMessage
				&& parseGarconScriptResultContent(item.message.content) !== null)
			|| (item.message instanceof ToolResultMessage
				&& item.pairedToolUse?.type === 'garcon-script-tool-use')
		));
}

function projectionBinding(input: ConversationFeedProjectionInput): ConversationFeedBinding {
	return input.bindingStartOrdinal === undefined
		? { chatId: input.chatId, transcriptViewId: input.transcriptViewId }
		: {
				chatId: input.chatId,
				transcriptViewId: input.transcriptViewId,
				bindingStartOrdinal: input.bindingStartOrdinal,
			};
}

function scriptDomAnchorAliases(renderModel: ConversationFeedRenderModel): Map<string, string> {
	const aliases = new Map<string, string>();
	for (const [useRowId, result] of renderModel.toolResultByUseRowId) {
		if (parseGarconScriptResultContent(result.content) === null) continue;
		const resultRowId = renderModel.toolResultRowIdByUseRowId.get(useRowId);
		if (resultRowId) aliases.set(`tool-result-${resultRowId}`, useRowId);
	}
	return aliases;
}

function toolGroups(model: ConversationVirtualFeedModel): ToolGroupVirtualFeedItem[] {
	return model.items.filter((item): item is ToolGroupVirtualFeedItem => item.kind === 'tool-group');
}

function sameToolGroupPresentation(
	left: ToolGroupVirtualFeedItem,
	right: ToolGroupVirtualFeedItem,
): boolean {
	if (
		left.key !== right.key ||
		left.expanded !== right.expanded ||
		left.members.length !== right.members.length
	) {
		return false;
	}
	return left.members.every((member, index) => {
		const other = right.members[index];
		if (member.item.id !== other.item.id) return false;
		if (member.item.kind !== 'message' || other.item.kind !== 'message') return true;
		return member.item.message.type === other.item.message.type;
	});
}

function toolGroupPresentationChanged(
	previous: ConversationVirtualFeedModel | undefined,
	next: ConversationVirtualFeedModel,
): boolean {
	if (!previous) return true;
	const before = toolGroups(previous);
	const after = toolGroups(next);
	if (before.length !== after.length) return true;
	for (const [index, group] of before.entries()) {
		const current = after[index];
		if (!current || !sameToolGroupPresentation(group, current)) return true;
	}
	return false;
}

function sameInput(
	left: ConversationFeedProjectionInput | null,
	right: ConversationFeedProjectionInput,
): boolean {
	return Boolean(
		left &&
		left.surfaceIdentity === right.surfaceIdentity &&
		left.rows === right.rows &&
		left.chatId === right.chatId &&
		left.transcriptViewId === right.transcriptViewId &&
		left.bindingStartOrdinal === right.bindingStartOrdinal &&
		left.mutationClock.dataRevision === right.mutationClock.dataRevision &&
		left.mutationClock.lastRevisionByKind === right.mutationClock.lastRevisionByKind &&
		left.hiddenToolTypes === right.hiddenToolTypes &&
		left.hiddenBashCommands === right.hiddenBashCommands &&
		left.showThinking === right.showThinking &&
		left.combineToolUseMessages === right.combineToolUseMessages &&
		(!right.combineToolUseMessages ||
			(left.expandedToolMemberIds === right.expandedToolMemberIds &&
				left.protectedVirtualKeys === right.protectedVirtualKeys)) &&
		left.isLiveWindow === right.isLiveWindow &&
		left.showRefreshError === right.showRefreshError &&
		left.earlierBoundary === right.earlierBoundary &&
		left.showLaterBoundary === right.showLaterBoundary &&
		left.scriptApprovalId === right.scriptApprovalId &&
		left.scriptActivities === right.scriptActivities &&
		left.pendingPermissions === right.pendingPermissions,
	);
}

function sameProjectionConfiguration(
	left: ConversationFeedProjectionInput | null,
	right: ConversationFeedProjectionInput,
): boolean {
	return Boolean(
		left &&
		left.surfaceIdentity === right.surfaceIdentity &&
		left.chatId === right.chatId &&
		left.transcriptViewId === right.transcriptViewId &&
		left.bindingStartOrdinal === right.bindingStartOrdinal &&
		left.hiddenToolTypes === right.hiddenToolTypes &&
		left.hiddenBashCommands === right.hiddenBashCommands &&
		left.showThinking === right.showThinking &&
		left.combineToolUseMessages === right.combineToolUseMessages &&
		(!right.combineToolUseMessages ||
			(left.expandedToolMemberIds === right.expandedToolMemberIds &&
				left.protectedVirtualKeys === right.protectedVirtualKeys)) &&
		left.isLiveWindow === right.isLiveWindow &&
		left.showRefreshError === right.showRefreshError &&
		left.earlierBoundary === right.earlierBoundary &&
		left.showLaterBoundary === right.showLaterBoundary &&
		left.scriptApprovalId === right.scriptApprovalId &&
		left.scriptActivities === right.scriptActivities &&
		left.pendingPermissions.length === right.pendingPermissions.length &&
		left.pendingPermissions.every(
			(permission, index) => permission === right.pendingPermissions[index],
		),
	);
}

export class ConversationFeedProjectionState {
	#renderModel = new ConversationFeedRenderModelController();
	#lastInput: ConversationFeedProjectionInput | null = null;
	#lastProjection: ConversationFeedProjection | null = null;
	#lastProjectedDataRevision = 0;
	#geometryRevision = 0;

	reconcile(input: ConversationFeedProjectionInput): ConversationFeedProjection {
		if (sameInput(this.#lastInput, input) && this.#lastProjection) return this.#lastProjection;

		const reconciliation = this.#renderModel.reconcileDetailed(
			input.surfaceIdentity,
			input.rows,
			projectionBinding(input),
		);
		const renderModel = reconciliation.model;
		const forceGeometry = reconciliation.change.kind === 'tail-appended'
			&& updatesScriptPair(reconciliation.change.appendedItems);
		const mutationKinds = new Set(
			conversationFeedMutationKindsSince(input.mutationClock, this.#lastProjectedDataRevision),
		);
		const incremental = this.#reconcileIncremental(input, reconciliation, mutationKinds);
		if (incremental) return incremental;

		const visibleTranscriptItems = this.#visibleTranscriptItems(renderModel.items, input);
		const model = buildConversationVirtualFeedModel({
			surfaceIdentity: input.surfaceIdentity,
			showRefreshError: input.showRefreshError,
			earlierBoundary: input.earlierBoundary,
			showLaterBoundary: input.showLaterBoundary,
			transcriptItems: visibleTranscriptItems,
			rowAliases: renderModel.scriptRowAliasByRowId,
			domAnchorAliases: scriptDomAnchorAliases(renderModel),
			transcriptViewId: input.transcriptViewId,
			pendingPermissions: input.pendingPermissions,
			scriptApprovalId: input.scriptApprovalId,
			combineToolUseMessages: input.combineToolUseMessages,
			expandedToolMemberIds: input.expandedToolMemberIds,
			protectedVirtualKeys: input.protectedVirtualKeys,
		});
		const keys = model.items.map((item) => item.key);
		const estimates = model.items.map(estimateConversationFeedItemSize);
		const previousGeometry = this.#lastProjection?.geometry;
		const identityChanged = previousGeometry?.surfaceIdentity !== input.surfaceIdentity;
		const geometryChanged =
			!previousGeometry ||
			identityChanged ||
			!arraysEqual(previousGeometry.keys, keys) ||
			!arraysEqual(previousGeometry.estimates, estimates) ||
			forceGeometry ||
			(input.combineToolUseMessages &&
				toolGroupPresentationChanged(this.#lastProjection?.model, model));

		if (!previousGeometry) mutationKinds.add('initial');
		else if (geometryChanged && mutationKinds.size === 0) {
			mutationKinds.add('presentation-structure');
		}

		const geometry = geometryChanged
			? {
					surfaceIdentity: input.surfaceIdentity,
					geometryRevision: ++this.#geometryRevision,
					keys,
					estimates,
					measurementReset: 'none' as const,
					mutationKinds,
					endBehavior: conversationFeedEndBehavior(mutationKinds, input.isLiveWindow),
				}
			: previousGeometry;

		return this.#commitProjection(input, renderModel, model, geometry);
	}

	#reconcileIncremental(
		input: ConversationFeedProjectionInput,
		reconciliation: ConversationFeedRenderModelReconciliation,
		mutationKinds: Set<ConversationFeedMutationKind>,
	): ConversationFeedProjection | null {
		const previous = this.#lastProjection;
		if (!previous || !sameProjectionConfiguration(this.#lastInput, input)) return null;

		let model: ConversationVirtualFeedModel;
		let geometry = previous.geometry;
		if (reconciliation.change.kind === 'unchanged') {
			model = previous.model;
		} else if (reconciliation.change.kind === 'tail-appended') {
			if (input.pendingPermissions.length > 0) return null;
			const appended = reconciliation.change.appendedItems;
			if (updatesScriptPair(appended)) return null;
			const visibleAppendedItems = this.#visibleTranscriptItems(
				appended,
				input,
			);
			if (visibleAppendedItems.length === 0) {
				return this.#commitProjection(input, reconciliation.model, previous.model, geometry);
			}
			let insertIndex = previous.model.transcriptEndIndex;
			if (input.combineToolUseMessages) {
				const combined = appendCombinedConversationTail(previous.model, input, visibleAppendedItems);
				if (!combined) return null;
				model = combined.model;
				insertIndex = combined.changedIndex;
			} else {
				const appended = appendConversationVirtualTranscriptTail(
					previous.model,
					input.surfaceIdentity,
					visibleAppendedItems,
				);
				if (!appended) return null;
				model = appended;
			}
			if (mutationKinds.size === 0) mutationKinds.add('presentation-structure');
			const insertedItems = model.items.slice(
				insertIndex,
				model.transcriptEndIndex,
			);
			const keys = previous.geometry.keys.slice(0, insertIndex).concat(
				insertedItems.map((item) => item.key),
				previous.geometry.keys.slice(previous.model.transcriptEndIndex),
			);
			const estimates = previous.geometry.estimates.slice(0, insertIndex).concat(
				insertedItems.map(estimateConversationFeedItemSize),
				previous.geometry.estimates.slice(previous.model.transcriptEndIndex),
			);
			if (insertIndex > previous.model.transcriptStartIndex) {
				estimates[insertIndex - 1] = estimateConversationFeedItemSize(model.items[insertIndex - 1]);
			}
			geometry = {
				surfaceIdentity: input.surfaceIdentity,
				geometryRevision: ++this.#geometryRevision,
				keys,
				estimates,
				measurementReset: 'none',
				mutationKinds,
				endBehavior: conversationFeedEndBehavior(mutationKinds, input.isLiveWindow),
			};
		} else {
			return null;
		}

		return this.#commitProjection(input, reconciliation.model, model, geometry);
	}

	#commitProjection(
		input: ConversationFeedProjectionInput,
		renderModel: ConversationFeedRenderModel,
		model: ConversationVirtualFeedModel,
		geometry: ConversationVirtualGeometrySnapshot,
	): ConversationFeedProjection {
		this.#lastProjectedDataRevision = input.mutationClock.dataRevision;
		this.#lastInput = input;
		this.#lastProjection = {
			renderModel,
			model,
			geometry,
			projectedDataRevision: input.mutationClock.dataRevision,
		};
		return this.#lastProjection;
	}

	#visibleTranscriptItems(
		items: ConversationFeedRenderItem[],
		input: ConversationFeedProjectionInput,
	): ConversationFeedRenderItem[] {
		return filterHiddenToolRenderItems(
			items,
			input.hiddenToolTypes,
			input.hiddenBashCommands,
		).filter(
			(item) =>
				conversationFeedItemLayout(item) !== 'hidden' &&
				(item.kind !== 'message' ||
					!(item.message instanceof ThinkingMessage) ||
					input.showThinking),
		);
	}

	reset(): void {
		this.#renderModel.reset();
		this.#lastInput = null;
		this.#lastProjection = null;
		this.#lastProjectedDataRevision = 0;
		this.#geometryRevision = 0;
	}
}
