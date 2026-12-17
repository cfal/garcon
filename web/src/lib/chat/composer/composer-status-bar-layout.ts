type Foldable = 'path' | 'branch' | 'commit' | 'agents';
type Action = Foldable | 'tasks' | 'stop';

interface TrayMeasurements {
	width: number;
	rem: number;
	loading: boolean;
	processing: boolean;
	visible: Record<Action, boolean>;
	fullWidths: Partial<Record<Action, number>>;
}

const foldOrder: Foldable[] = ['path', 'branch', 'commit', 'agents'];
const icon = 32;
const gap = 8;
const slots = (count: number) => count * icon + Math.max(0, count - 1) * gap;

export function fitComposerStatusBar({ width, rem, loading, processing, visible, fullWidths }: TrayMeasurements) {
	const count = Object.values(visible).filter(Boolean).length;
	const candidates = foldOrder.filter((id) => visible[id]);
	const folded = new Set<Foldable>();
	const full = new Set<Action>();
	if (width <= 0) return { folded, full, hideLoader: false };
	const status = processing ? 5 * rem + gap : 0;
	const loader = loading ? rem + gap : 0;
	let remaining = width - status - loader - slots(count);

	if (remaining < 0 && candidates.length >= 2) {
		for (const id of candidates) {
			folded.add(id);
			if (folded.size > 1) remaining += icon + gap;
			if (remaining >= 0) break;
		}
	}

	const hideLoader = loading && processing && remaining + status < rem + gap;
	for (const id of ['tasks', 'agents', 'stop', 'commit'] as const) {
		if (!visible[id] || (id !== 'tasks' && id !== 'stop' && folded.has(id))) continue;
		const measured = fullWidths[id];
		if (!measured) continue;
		const extra = Math.max(0, measured - icon);
		if (extra <= remaining) {
			full.add(id);
			remaining -= extra;
		}
	}
	return { folded, full, hideLoader };
}
