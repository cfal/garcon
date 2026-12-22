import { describe, expect, it } from 'vitest';

import {
	mergeSidebarSearchResults,
	sortChatSearchResults,
	sortChatSearchResultsByIdOrder,
	visibleChatSearchTimePrefix,
} from '$lib/sidebar/search/search-result-order.js';
import type { ChatSessionRecord } from '$lib/chat/sessions/chat-session-types';
import { compareChatOrderNewestFirst } from '$shared/chat-order-sort';
import type { WorkflowSidebarRun } from '$shared/workflow-types';

function chat(
	id: string,
	createdAt: string | null,
	lastActivityAt: string | null,
): ChatSessionRecord {
	return {
		id,
		parentChatId: null,
		lineage: null,
		projectPath: '/workspace',
		orderGroup: 'normal',
		title: id,
		agentId: 'claude',
		model: null,
		permissionMode: 'default',
		thinkingMode: 'low',
		agentSettings: { ownerId: 'claude', schemaVersion: 1, values: {} },
		createdAt,
		lastActivityAt,
		lastReadAt: null,
		isPinned: false,
		isArchived: false,
		isProcessing: false,
		processingPhase: null,
		isUnread: false,
		activityStatus: null,
		canReloadFromNativeHistory: false,
		status: 'draft',
		agentOwnershipEpoch: null,
		lastMessage: '',
		tags: [],
	};
}

function run(id: string, overrides: Partial<WorkflowSidebarRun> = {}): WorkflowSidebarRun {
	return {
		runId: id,
		name: id,
		status: 'completed',
		origin: { kind: 'manual' },
		definitionId: 'definition-1',
		updatedAt: '2025-01-01T00:00:00.000Z',
		journalVersion: 1,
		attention: { running: 0, awaitingDecision: 0, failed: 0, unknown: 0, budgetLimited: 0 },
		hasUnresolvedAttempts: false,
		links: [],
		linksTruncated: false,
		projectPath: '/workspace',
		executorId: 'local',
		childChatIds: [],
		ownedChatIds: [],
		isArchived: false,
		isPinned: false,
		...overrides,
	};
}

function runIdAt(timestamp: string): string {
	return String(Date.parse(timestamp) * 1000);
}

describe('chat search result ordering', () => {
	const older = chat('older', '2025-01-01T00:00:00.000Z', '2025-04-01T00:00:00.000Z');
	const newer = chat('newer', '2025-03-01T00:00:00.000Z', '2025-02-01T00:00:00.000Z');

	it('preserves relevance input order without mutating it', () => {
		const input = [older, newer];
		const result = sortChatSearchResults(input, 'relevance');
		expect(result).toEqual(input);
		expect(result).not.toBe(input);
	});

	it('sorts activity and creation newest first', () => {
		expect(sortChatSearchResults([newer, older], 'activity').map((entry) => entry.id)).toEqual([
			'older',
			'newer',
		]);
		expect(sortChatSearchResults([older, newer], 'created').map((entry) => entry.id)).toEqual([
			'newer',
			'older',
		]);
	});

	it('matches shared timestamp fallback semantics for decorated sorts', () => {
		const input = [
			chat('1700000000000000', null, null),
			chat('not-canonical', 'invalid', '2026-01-02T00:00:00.000Z'),
			chat('tied-b', '2026-01-01T00:00:00.000Z', 'invalid'),
			chat('tied-a', '2026-01-01T00:00:00.000Z', null),
		];
		for (const sort of ['activity', 'created'] as const) {
			const compare = compareChatOrderNewestFirst(sort);
			const expected = [...input].sort(
				(left, right) => compare(left, right) || left.id.localeCompare(right.id),
			);
			expect(sortChatSearchResults(input, sort)).toEqual(expected);
		}
	});

	it('replays a committed ID order while leaving source records live', () => {
		const input = [older, newer, chat('unknown', null, null)];
		const result = sortChatSearchResultsByIdOrder(input, ['newer', 'older']);
		expect(result.map((entry) => entry.id)).toEqual(['newer', 'older', 'unknown']);
		expect(result[0]).toBe(newer);
		expect(result).not.toBe(input);
	});

	it('holds rows beyond an incomplete transcript frontier', () => {
		const sorted = [newer, older, chat('oldest', '2024-01-01T00:00:00.000Z', null)];
		expect(visibleChatSearchTimePrefix(sorted, new Set(['newer', 'older']), true)).toEqual([
			newer,
			older,
		]);
		expect(visibleChatSearchTimePrefix(sorted, new Set(['newer']), false)).toEqual(sorted);
	});

	it('keeps metadata matches visible when no loaded transcript row survives validation', () => {
		const sorted = [newer, older];
		expect(visibleChatSearchTimePrefix(sorted, new Set(), true)).toEqual(sorted);
		expect(visibleChatSearchTimePrefix(sorted, new Set(['missing-chat']), true)).toEqual(sorted);
	});

	it('does not reorder chat-only relevance or time-sorted results from sidebar order', () => {
		const input = [newer, older];
		const result = mergeSidebarSearchResults(input, [], ['older', 'newer']);
		expect(result.map((entry) => entry.id)).toEqual(['newer', 'older']);
		expect(result[0]?.kind === 'chat' && result[0].chat).toBe(newer);
	});

	it('stably merges run order while preserving the chat result subsequence', () => {
		const result = mergeSidebarSearchResults(
			[newer, older],
			[run('run-a'), run('run-b')],
			['run-a', 'older', 'run-b', 'newer'],
		);
		expect(result.map((entry) => entry.id)).toEqual(['run-a', 'run-b', 'newer', 'older']);
		expect(result.filter((entry) => entry.kind === 'chat').map((entry) => entry.id)).toEqual([
			'newer',
			'older',
		]);
		expect(
			result.filter((entry) => entry.kind === 'workflow-run').map((entry) => entry.id),
		).toEqual(['run-a', 'run-b']);
	});

	it('uses run activity instead of sidebar rank for activity-sorted mixed results', () => {
		const midpoint = chat('chat-midpoint', null, '2025-03-01T00:00:00.000Z');
		const result = mergeSidebarSearchResults(
			[midpoint],
			[
				run('run-old-pinned', { updatedAt: '2025-01-01T00:00:00.000Z', isPinned: true }),
				run('run-new', { updatedAt: '2025-04-01T00:00:00.000Z' }),
			],
			['run-old-pinned', 'chat-midpoint', 'run-new'],
			'activity',
		);
		expect(result.map((entry) => entry.id)).toEqual(['run-new', 'chat-midpoint', 'run-old-pinned']);
	});

	it('uses ID-derived run creation time with updatedAt fallback for creation sorting', () => {
		const midpoint = chat('chat-midpoint', '2025-02-15T00:00:00.000Z', null);
		const result = mergeSidebarSearchResults(
			[midpoint],
			[
				run('run-fallback', { updatedAt: '2025-02-01T00:00:00.000Z' }),
				run(runIdAt('2025-03-01T00:00:00.000Z'), {
					updatedAt: '2025-01-01T00:00:00.000Z',
				}),
			],
			['run-fallback', 'chat-midpoint', runIdAt('2025-03-01T00:00:00.000Z')],
			'created',
		);
		expect(result.map((entry) => entry.id)).toEqual([
			runIdAt('2025-03-01T00:00:00.000Z'),
			'chat-midpoint',
			'run-fallback',
		]);
	});

	it('breaks mixed timestamp ties by result ID', () => {
		const tiedChat = chat('a-chat', '2025-01-01T00:00:00.000Z', '2025-01-01T00:00:00.000Z');
		const result = mergeSidebarSearchResults(
			[tiedChat],
			[
				run('z-run', { updatedAt: '2025-01-01T00:00:00.000Z' }),
				run('a-run', { updatedAt: '2025-01-01T00:00:00.000Z' }),
			],
			[],
			'activity',
		);
		expect(result.map((entry) => entry.id)).toEqual(['a-chat', 'a-run', 'z-run']);
	});

	it('preserves committed chat order when live timestamps change before revalidation', () => {
		const result = mergeSidebarSearchResults(
			[newer, older],
			[run('run-old', { updatedAt: '2025-01-01T00:00:00.000Z' })],
			[],
			'activity',
		);
		expect(result.map((entry) => entry.id)).toEqual(['newer', 'older', 'run-old']);
	});
});
