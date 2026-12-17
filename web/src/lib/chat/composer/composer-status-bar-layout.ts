const foldOrder = ['path', 'branch', 'commit', 'agents'] as const;
const expandOrder = ['tasks', 'agents', 'stop', 'commit'] as const;
export type FoldableTrayAction = typeof foldOrder[number];
type LabelledAction = typeof expandOrder[number];
export type TrayAction = FoldableTrayAction | LabelledAction;

interface TrayMeasurements {
	width: number;
	rem: number;
	loading: boolean;
	processing: boolean;
	visible: Record<TrayAction, boolean>;
	labelWidths: Record<LabelledAction, number>;
}

const paddingAndIconsRem = { tasks: 2, agents: 2, stop: 2.375, commit: 1.25 };
const borderAndRoundingPx = 3;
const icon = 32;
const gap = 8;

function compactWidth(count: number) {
	return count * icon + Math.max(0, count - 1) * gap;
}

export function fitComposerStatusBar({ width, rem, loading, processing, visible, labelWidths }: TrayMeasurements) {
	const folded = new Set<TrayAction>();
	const full = new Set<LabelledAction>();
	if (width <= 0) return { folded, full, actionGap: gap, hideLoader: false, hideStatus: false };
	const status = processing ? 5 * rem + gap : 0;
	const loader = loading ? rem + gap : 0;
	const actionBudget = width - status - loader;
	let slots = Object.values(visible).filter(Boolean).length;
	const candidates = foldOrder.filter((id) => visible[id]);
	if (candidates.length >= 2) {
		for (const id of candidates) {
			if (compactWidth(slots) <= actionBudget) break;
			if (folded.size > 0) slots--;
			folded.add(id);
		}
	}

	const actionsWidth = compactWidth(slots);
	const spaceBesideActions = width - actionsWidth;
	const actionGap = slots > 1 && spaceBesideActions < 0
		? Math.max(0, Math.floor((width - slots * icon) / (slots - 1)))
		: gap;
	const hideLoader = loading && spaceBesideActions < loader + (processing ? 2 * rem + gap : 0);
	const hideStatus = processing && spaceBesideActions < 1.5 * rem + gap;

	let remaining = actionBudget - actionsWidth;
	for (const id of expandOrder) {
		if (!visible[id] || folded.has(id) || !labelWidths[id]) continue;
		const fullWidth = labelWidths[id] + paddingAndIconsRem[id] * rem + borderAndRoundingPx;
		const extra = Math.max(0, fullWidth - icon);
		if (extra <= remaining) {
			full.add(id);
			remaining -= extra;
		}
	}
	return { folded, full, actionGap, hideLoader, hideStatus };
}
