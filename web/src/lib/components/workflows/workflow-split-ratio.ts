export const WORKFLOW_SPLIT_DEFAULT_RATIO = 0.5;
export const WORKFLOW_SPLIT_KEYBOARD_STEP = 0.05;
export const WORKFLOW_SPLIT_MIN_RATIO = 0.3;
export const WORKFLOW_SPLIT_MAX_RATIO = 0.73;
export const WORKFLOW_SPLIT_PRIMARY_CAP_RATIO = 0.48;
export const WORKFLOW_SPLIT_PRIMARY_MIN_PX = 255;
export const WORKFLOW_SPLIT_SECONDARY_MIN_PX = 310;

export interface WorkflowSplitBounds {
	readonly min: number;
	readonly max: number;
}

export function workflowSplitBounds(width: number): WorkflowSplitBounds {
	if (!Number.isFinite(width) || width <= 0) {
		return { min: WORKFLOW_SPLIT_MIN_RATIO, max: WORKFLOW_SPLIT_MAX_RATIO };
	}
	const min = Math.max(
		WORKFLOW_SPLIT_MIN_RATIO,
		Math.min(WORKFLOW_SPLIT_PRIMARY_CAP_RATIO, WORKFLOW_SPLIT_PRIMARY_MIN_PX / width),
	);
	const max = Math.max(
		min,
		Math.min(WORKFLOW_SPLIT_MAX_RATIO, 1 - WORKFLOW_SPLIT_SECONDARY_MIN_PX / width),
	);
	return { min, max };
}

export function clampWorkflowSplitRatio(ratio: number, bounds: WorkflowSplitBounds): number {
	if (!Number.isFinite(ratio)) return bounds.min;
	return Math.min(bounds.max, Math.max(bounds.min, ratio));
}

export function workflowSplitRatioAt(
	clientX: number,
	rect: { readonly left: number; readonly width: number },
	direction: 'ltr' | 'rtl',
): number {
	if (!(rect.width > 0)) return Number.NaN;
	const offset = direction === 'rtl' ? rect.left + rect.width - clientX : clientX - rect.left;
	return offset / rect.width;
}
