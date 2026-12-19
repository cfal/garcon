import { describe, expect, it } from 'vitest';
import {
	sidebarWorkflowAttentionBadges,
	sidebarWorkflowChildAttentionBadges,
} from '../sidebar-workflow-item.js';

describe('sidebar workflow attention badges', () => {
	it('keeps a pending decision visible alongside running work', () => {
		expect(
			sidebarWorkflowAttentionBadges(
				{ running: 2, awaitingDecision: 1, failed: 0, unknown: 0, budgetLimited: 0 },
				{ processing: 0, unread: 0 },
			),
		).toEqual([
			{ key: 'awaitingDecision', count: 1 },
			{ key: 'running', count: 2 },
		]);
	});

	it('orders user attention before child attention and omits zero counts', () => {
		expect(
			sidebarWorkflowAttentionBadges(
				{ running: 1, awaitingDecision: 1, failed: 2, unknown: 3, budgetLimited: 4 },
				{ processing: 5, unread: 6 },
			),
		).toEqual([
			{ key: 'awaitingDecision', count: 1 },
			{ key: 'failed', count: 2 },
			{ key: 'unknown', count: 3 },
			{ key: 'budgetLimited', count: 4 },
			{ key: 'running', count: 1 },
			{ key: 'processing', count: 5 },
			{ key: 'unread', count: 6 },
		]);
	});

	it('returns no badges for idle runs without child attention', () => {
		expect(
			sidebarWorkflowAttentionBadges(
				{ running: 0, awaitingDecision: 0, failed: 0, unknown: 0, budgetLimited: 0 },
				{ processing: 0, unread: 0 },
			),
		).toEqual([]);
	});

	it('derives only child attention for group rows', () => {
		expect(sidebarWorkflowChildAttentionBadges({ processing: 2, unread: 1 })).toEqual([
			{ key: 'processing', count: 2 },
			{ key: 'unread', count: 1 },
		]);
		expect(sidebarWorkflowChildAttentionBadges({ processing: 0, unread: 0 })).toEqual([]);
	});
});
