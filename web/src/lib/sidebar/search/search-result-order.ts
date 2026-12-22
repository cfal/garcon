import { chatActivityTimeMs, chatCreationTimeMs } from '$shared/chat-order-sort';
import type { ChatSearchSort } from '$shared/chat-search';
import type { ChatSessionRecord } from '$lib/chat/sessions/chat-session-types';
import type { WorkflowSidebarRun } from '$shared/workflow-types';
import { workflowRunCreatedAt } from './workflow-run-search.js';

export type SidebarSearchResult =
	| { kind: 'chat'; id: string; chat: ChatSessionRecord }
	| { kind: 'workflow-run'; id: string; run: WorkflowSidebarRun };

type ChatSidebarSearchResult = Extract<SidebarSearchResult, { kind: 'chat' }>;
type TimedSidebarSearchResult = { result: SidebarSearchResult; time: number };

function workflowRunOrderTimestamps(run: WorkflowSidebarRun) {
	return {
		id: run.runId,
		createdAt: workflowRunCreatedAt(run),
		lastActivityAt: run.updatedAt,
	};
}

function compareTimedResults(
	left: TimedSidebarSearchResult,
	right: TimedSidebarSearchResult,
): number {
	return right.time - left.time || left.result.id.localeCompare(right.result.id);
}

function mergeTimeSortedResults(
	chats: readonly ChatSidebarSearchResult[],
	workflowRuns: readonly WorkflowSidebarRun[],
	sort: Exclude<ChatSearchSort, 'relevance'>,
): SidebarSearchResult[] {
	const timeFor = sort === 'created' ? chatCreationTimeMs : chatActivityTimeMs;
	const timedChats: TimedSidebarSearchResult[] = chats.map((result) => ({
		result,
		time: timeFor(result.chat),
	}));
	const timedRuns = workflowRuns
		.map((run): TimedSidebarSearchResult => {
			const result: SidebarSearchResult = { kind: 'workflow-run', id: run.runId, run };
			return { result, time: timeFor(workflowRunOrderTimestamps(run)) };
		})
		.sort(compareTimedResults);
	const merged: SidebarSearchResult[] = [];
	let chatIndex = 0;
	let runIndex = 0;
	while (chatIndex < timedChats.length || runIndex < timedRuns.length) {
		const chat = timedChats[chatIndex];
		const run = timedRuns[runIndex];
		if (!chat) {
			if (run) merged.push(run.result);
			runIndex += 1;
			continue;
		}
		if (!run) {
			merged.push(chat.result);
			chatIndex += 1;
			continue;
		}
		if (compareTimedResults(chat, run) <= 0) {
			merged.push(chat.result);
			chatIndex += 1;
		} else {
			merged.push(run.result);
			runIndex += 1;
		}
	}
	return merged;
}

export function mergeSidebarSearchResults(
	chats: readonly ChatSessionRecord[],
	workflowRuns: readonly WorkflowSidebarRun[] = [],
	sidebarOrder: readonly string[] = [],
	sort: ChatSearchSort = 'relevance',
): SidebarSearchResult[] {
	const chatResults: ChatSidebarSearchResult[] = chats.map(
		(chat) => ({ kind: 'chat', id: chat.id, chat }) as const,
	);
	if (workflowRuns.length === 0) return chatResults;
	if (sort !== 'relevance') return mergeTimeSortedResults(chatResults, workflowRuns, sort);

	const runsById = new Map(workflowRuns.map((run) => [run.runId, run]));
	const runResults: SidebarSearchResult[] = [];
	for (const id of sidebarOrder) {
		const run = runsById.get(id);
		if (!run) continue;
		runResults.push({ kind: 'workflow-run', id, run });
		runsById.delete(id);
	}
	for (const run of runsById.values()) {
		runResults.push({ kind: 'workflow-run', id: run.runId, run });
	}

	const rankById = new Map(sidebarOrder.map((id, index) => [id, index]));
	const merged: SidebarSearchResult[] = [];
	let chatIndex = 0;
	let runIndex = 0;
	while (chatIndex < chatResults.length || runIndex < runResults.length) {
		const chat = chatResults[chatIndex];
		const run = runResults[runIndex];
		if (!chat) {
			merged.push(...runResults.slice(runIndex));
			break;
		}
		if (!run) {
			merged.push(...chatResults.slice(chatIndex));
			break;
		}
		const chatRank = rankById.get(chat.id) ?? Number.POSITIVE_INFINITY;
		const runRank = rankById.get(run.id) ?? Number.POSITIVE_INFINITY;
		if (runRank < chatRank) {
			merged.push(run);
			runIndex += 1;
		} else {
			merged.push(chat);
			chatIndex += 1;
		}
	}
	return merged;
}

export function sortChatSearchResults(
	chats: readonly ChatSessionRecord[],
	sort: ChatSearchSort,
): ChatSessionRecord[] {
	if (sort === 'relevance') return [...chats];
	const timeFor = sort === 'created' ? chatCreationTimeMs : chatActivityTimeMs;
	return chats
		.map((chat) => ({ chat, time: timeFor(chat) }))
		.sort((left, right) => right.time - left.time || left.chat.id.localeCompare(right.chat.id))
		.map(({ chat }) => chat);
}

export function captureChatSearchTimeOrder(
	chats: readonly ChatSessionRecord[],
	sort: ChatSearchSort,
): string[] | null {
	if (sort === 'relevance') return null;
	return sortChatSearchResults(chats, sort).map((chat) => chat.id);
}

export function sortChatSearchResultsByIdOrder(
	chats: readonly ChatSessionRecord[],
	orderedChatIds: readonly string[],
): ChatSessionRecord[] {
	const priorityByChatId = new Map(orderedChatIds.map((chatId, index) => [chatId, index]));
	return [...chats].sort((left, right) => {
		const leftPriority = priorityByChatId.get(left.id);
		const rightPriority = priorityByChatId.get(right.id);
		if (leftPriority === undefined) {
			return rightPriority === undefined ? left.id.localeCompare(right.id) : 1;
		}
		if (rightPriority === undefined) return -1;
		return leftPriority - rightPriority;
	});
}

export function sortChatSearchResultsWithCommittedTimeOrder(
	chats: readonly ChatSessionRecord[],
	sort: ChatSearchSort,
	committedTimeOrder: readonly string[] | null,
): ChatSessionRecord[] {
	if (sort === 'relevance' || committedTimeOrder === null) {
		return sortChatSearchResults(chats, sort);
	}
	return sortChatSearchResultsByIdOrder(chats, committedTimeOrder);
}

export function visibleChatSearchTimePrefix(
	sortedChats: readonly ChatSessionRecord[],
	loadedTranscriptChatIds: ReadonlySet<string>,
	pagingIncomplete: boolean,
): ChatSessionRecord[] {
	if (!pagingIncomplete) return [...sortedChats];
	let frontierIndex = -1;
	for (let index = 0; index < sortedChats.length; index += 1) {
		if (loadedTranscriptChatIds.has(sortedChats[index].id)) frontierIndex = index;
	}
	return frontierIndex < 0 ? [...sortedChats] : sortedChats.slice(0, frontierIndex + 1);
}
