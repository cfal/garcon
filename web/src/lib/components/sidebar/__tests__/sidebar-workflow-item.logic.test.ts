import { describe, expect, it } from 'vitest';
import { sidebarWorkflowInlineBadges } from '../sidebar-workflow-item.js';

describe('sidebar workflow inline attention badges', () => {
	it('orders failure and budget attention before child attention and omits zero counts', () => {
		expect(
			sidebarWorkflowInlineBadges(
				{ running: 1, awaitingDecision: 1, failed: 2, unknown: 3, budgetLimited: 4 },
				{ processing: 5, unread: 6 },
			),
		).toEqual([
			{ key: 'failed', count: 2 },
			{ key: 'unknown', count: 3 },
			{ key: 'budgetLimited', count: 4 },
			{ key: 'processing', count: 5 },
			{ key: 'unread', count: 6 },
		]);
	});

	it('leaves decision and running counts out of inline badges', () => {
		expect(
			sidebarWorkflowInlineBadges(
				{ running: 2, awaitingDecision: 1, failed: 0, unknown: 0, budgetLimited: 0 },
				{ processing: 0, unread: 0 },
			),
		).toEqual([]);
	});

	it('keeps partial child and failure counts without zero-count placeholders', () => {
		expect(
			sidebarWorkflowInlineBadges(
				{ running: 0, awaitingDecision: 0, failed: 3, unknown: 0, budgetLimited: 0 },
				{ processing: 0, unread: 2 },
			),
		).toEqual([
			{ key: 'failed', count: 3 },
			{ key: 'unread', count: 2 },
		]);
	});

	it('derives child-only inline attention and returns no badges for idle runs', () => {
		expect(
			sidebarWorkflowInlineBadges(
				{ running: 0, awaitingDecision: 0, failed: 0, unknown: 0, budgetLimited: 0 },
				{ processing: 2, unread: 1 },
			),
		).toEqual([
			{ key: 'processing', count: 2 },
			{ key: 'unread', count: 1 },
		]);
		expect(
			sidebarWorkflowInlineBadges(
				{ running: 0, awaitingDecision: 0, failed: 0, unknown: 0, budgetLimited: 0 },
				{ processing: 0, unread: 0 },
			),
		).toEqual([]);
	});
});
