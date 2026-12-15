const WORKSPACE_WINDOW_ADD_CONTROL_WIDTH_PX = 28;
const WORKSPACE_WINDOW_ADD_CONTROL_GAP_PX = 2;

export interface WorkspaceWindowTabMeasure {
	readonly naturalWidth: number;
	readonly viewportWidth: number;
	readonly controlsWidth: number;
}

export interface WorkspaceWindowInlineAddActionInput {
	measure: WorkspaceWindowTabMeasure | null;
	eligibleCount: number;
	controlWidthPx?: number;
}

export function resolveWorkspaceWindowInlineAddActionCount({
	measure,
	eligibleCount,
	controlWidthPx = WORKSPACE_WINDOW_ADD_CONTROL_WIDTH_PX,
}: WorkspaceWindowInlineAddActionInput): number {
	if (!measure || eligibleCount <= 0 || measure.viewportWidth <= 0) return 0;

	const availableWidth = measure.viewportWidth + measure.controlsWidth;

	for (let candidate = eligibleCount; candidate >= 0; candidate -= 1) {
		const candidateControlsWidth = workspaceWindowAddControlsWidth(
			candidate,
			eligibleCount,
			controlWidthPx,
		);
		if (measure.naturalWidth + candidateControlsWidth <= availableWidth) {
			return candidate;
		}
	}

	return 0;
}

export function workspaceWindowAddControlsWidth(
	inlineCount: number,
	eligibleCount: number,
	controlWidthPx: number,
): number {
	const controlCount = Math.min(inlineCount + 1, eligibleCount);
	return (
		controlCount * controlWidthPx +
		Math.max(0, controlCount - 1) * WORKSPACE_WINDOW_ADD_CONTROL_GAP_PX
	);
}
