import { describe, expect, it } from 'vitest';
import {
	clampWorkflowSplitRatio,
	WORKFLOW_SPLIT_DEFAULT_RATIO,
	WORKFLOW_SPLIT_KEYBOARD_STEP,
	WORKFLOW_SPLIT_MAX_RATIO,
	WORKFLOW_SPLIT_MIN_RATIO,
	WORKFLOW_SPLIT_PRIMARY_MIN_PX,
	WORKFLOW_SPLIT_SECONDARY_MIN_PX,
	workflowSplitBounds,
	workflowSplitRatioAt,
} from '../workflow-split-ratio.js';

describe('workflowSplitBounds', () => {
	it('uses the percentage limits when both panes fit on a wide surface', () => {
		expect(workflowSplitBounds(1400)).toEqual({
			min: WORKFLOW_SPLIT_MIN_RATIO,
			max: WORKFLOW_SPLIT_MAX_RATIO,
		});
	});

	it('keeps a minimum width for the scenario pane when the surface is moderately wide', () => {
		expect(workflowSplitBounds(1100)).toEqual({
			min: WORKFLOW_SPLIT_MIN_RATIO,
			max: 1 - WORKFLOW_SPLIT_SECONDARY_MIN_PX / 1100,
		});
	});

	it('keeps a minimum width for each pane on a narrow split', () => {
		const bounds = workflowSplitBounds(600);
		expect(bounds.min).toBeCloseTo(WORKFLOW_SPLIT_PRIMARY_MIN_PX / 600);
		expect(bounds.max).toBeCloseTo(1 - WORKFLOW_SPLIT_SECONDARY_MIN_PX / 600);
		expect(bounds.min).toBeLessThan(bounds.max);
	});

	it('caps the lower bound and never reports an inverted range', () => {
		const narrow = workflowSplitBounds(320);
		expect(narrow.min).toBeCloseTo(0.48);
		expect(narrow.max).toBe(narrow.min);
	});

	it('falls back to the percentage limits when the surface is not measured', () => {
		expect(workflowSplitBounds(0)).toEqual({
			min: WORKFLOW_SPLIT_MIN_RATIO,
			max: WORKFLOW_SPLIT_MAX_RATIO,
		});
		expect(workflowSplitBounds(Number.NaN)).toEqual({
			min: WORKFLOW_SPLIT_MIN_RATIO,
			max: WORKFLOW_SPLIT_MAX_RATIO,
		});
		expect(workflowSplitBounds(Number.POSITIVE_INFINITY)).toEqual({
			min: WORKFLOW_SPLIT_MIN_RATIO,
			max: WORKFLOW_SPLIT_MAX_RATIO,
		});
	});
});

describe('clampWorkflowSplitRatio', () => {
	const bounds = { min: 0.3, max: 0.73 };

	it('returns ratios inside the bounds unchanged', () => {
		expect(clampWorkflowSplitRatio(0.58, bounds)).toBe(0.58);
	});

	it('clamps to the nearest bound', () => {
		expect(clampWorkflowSplitRatio(0.1, bounds)).toBe(0.3);
		expect(clampWorkflowSplitRatio(0.95, bounds)).toBe(0.73);
	});

	it('treats an unmeasurable position as the lower bound', () => {
		expect(clampWorkflowSplitRatio(Number.NaN, bounds)).toBe(0.3);
	});
});

describe('workflowSplitRatioAt', () => {
	const rect = { left: 100, width: 1000 };

	it('measures the share before the pointer in left-to-right layouts', () => {
		expect(workflowSplitRatioAt(100, rect, 'ltr')).toBe(0);
		expect(workflowSplitRatioAt(680, rect, 'ltr')).toBe(0.58);
		expect(workflowSplitRatioAt(1100, rect, 'ltr')).toBe(1);
	});

	it('measures the share after the pointer in right-to-left layouts', () => {
		expect(workflowSplitRatioAt(1100, rect, 'rtl')).toBe(0);
		expect(workflowSplitRatioAt(520, rect, 'rtl')).toBe(0.58);
		expect(workflowSplitRatioAt(100, rect, 'rtl')).toBe(1);
	});

	it('reports an unmeasurable surface instead of a ratio', () => {
		expect(workflowSplitRatioAt(680, { left: 0, width: 0 }, 'ltr')).toBeNaN();
	});
});

describe('workflow split constants', () => {
	it('steps by five percent and resets to an even split', () => {
		expect(WORKFLOW_SPLIT_KEYBOARD_STEP).toBe(0.05);
		expect(WORKFLOW_SPLIT_DEFAULT_RATIO).toBe(0.5);
	});
});
