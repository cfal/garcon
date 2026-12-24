import { describe, expect, it } from 'vitest';
import { fitComposerStatusBar } from '../composer-status-bar-layout';

const idle = { path: true, branch: true, tasks: true, agents: true, workflow: false, commit: true, stop: false };
const processing = { ...idle, path: false, branch: false, stop: true };
const measure = (width: number, visible = idle) =>
	fitComposerStatusBar({
		width, visible, processing: visible.stop, rem: 16,
		labelWidths: { tasks: 5, agents: 5, commit: 207, stop: 37 },
	});

describe('quick tray layout', () => {
	it.each([
		[0, []],
		[192, []],
		[191.99, ['path', 'branch']],
		[152, ['path', 'branch']],
		[151.99, ['path', 'branch', 'commit']],
		[112, ['path', 'branch', 'commit']],
		[111.99, ['path', 'branch', 'commit', 'agents']],
	] as const)('fits five idle actions at %spx', (width, folded) => {
		expect([...measure(width).folded]).toEqual(folded);
	});

	it('waits for actual dimensions before showing variable-width labels', () => {
		expect(measure(0).full.size).toBe(0);
		const unmeasured = fitComposerStatusBar({
			width: 400, visible: processing, processing: true, rem: 16,
			labelWidths: { tasks: 5, agents: 5, commit: 0, stop: 0 },
		});
		expect([...unmeasured.full]).toEqual(['tasks', 'agents']);
	});

	it('reserves no extra width for empty counts at larger font sizes', () => {
		const layout = fitComposerStatusBar({
			width: 245, visible: idle, processing: false, rem: 24,
			labelWidths: { tasks: 0, agents: 0, commit: 52, stop: 0 },
		});
		expect([...layout.full]).toEqual(['commit']);
	});

	it('spends spare width on counts before large stats', () => {
		expect([...measure(192).full]).toEqual([]);
		expect([...measure(208).full]).toEqual(['tasks', 'agents']);
		expect(measure(405.99).full.has('commit')).toBe(false);
		expect(measure(406).full.has('commit')).toBe(true);
	});

	it('preserves Stop and tasks before showing processing status', () => {
		expect(measure(240, processing).folded.size).toBe(0);
		expect([...measure(239.99, processing).folded]).toEqual(['commit', 'agents']);
		expect(measure(143.99, processing).hideStatus).toBe(true);
		expect(measure(144, processing).hideStatus).toBe(false);
	});

	it('keeps compact actions inside the available width even with a single foldable action', () => {
		for (const visible of [processing, { ...processing, agents: false }, { ...processing, commit: false }]) {
			for (const width of [96, 98, 103.484375, 104.5, 111.99, 112, 120, 136, 160, 175]) {
				const { folded, full, actionGap } = measure(width, visible);
				expect(folded.has('tasks') || folded.has('stop')).toBe(false);
				expect(folded.size).not.toBe(1);
				expect(full.size).toBe(0);
				expect(3 * 32 + 2 * actionGap).toBeLessThanOrEqual(width);
				expect(actionGap).toBeGreaterThanOrEqual(0);
				expect(Number.isInteger(actionGap)).toBe(true);
			}
		}
	});

	it('never replaces a single foldable action with a menu', () => {
		expect(measure(96, { ...processing, agents: false }).folded.size).toBe(0);
		expect([...measure(100, { ...idle, branch: false, commit: false }).folded]).toEqual(['path', 'agents']);
	});

	it.each([
		[232, []],
		[231.99, ['path', 'branch']],
		[192, ['path', 'branch']],
		[191.99, ['path', 'branch', 'commit']],
		[152, ['path', 'branch', 'commit']],
		[151.99, ['path', 'branch', 'commit', 'workflow']],
		[112, ['path', 'branch', 'commit', 'workflow']],
		[111.99, ['path', 'branch', 'commit', 'workflow', 'agents']],
	] as const)('places the workflow button with delegated actions at %spx', (width, folded) => {
		const layout = measure(width, { ...idle, workflow: true });
		expect([...layout.folded]).toEqual(folded);
	});

	it('keeps agents inline when both agents and workflow fit as two compact icons', () => {
		const visible = {
			...idle,
			path: false,
			branch: false,
			commit: false,
			tasks: false,
			workflow: true,
		};
		expect(measure(72, visible).folded.size).toBe(0);
		expect(measure(71.99, visible).folded.has('workflow')).toBe(true);
	});

	it('does not open an overflow menu for a lone workflow icon', () => {
		const visible = {
			...idle,
			path: false,
			branch: false,
			commit: false,
			agents: false,
			tasks: false,
			workflow: true,
			stop: false,
		};
		expect(measure(32, visible).folded.size).toBe(0);
	});
});
