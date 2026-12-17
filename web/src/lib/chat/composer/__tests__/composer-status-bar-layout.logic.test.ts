import { describe, expect, it } from 'vitest';
import { fitComposerStatusBar } from '../composer-status-bar-layout';

const idle = { path: true, branch: true, tasks: true, agents: true, commit: true, stop: false };
const processing = { ...idle, path: false, branch: false, stop: true };
const measure = (width: number, visible = idle, loading = false) =>
	fitComposerStatusBar({
		width, visible, loading, processing: visible.stop, rem: 16,
		fullWidths: { tasks: 40, agents: 40, commit: 230, stop: 78 },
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
			width: 400, visible: processing, processing: true, loading: false, rem: 16,
			fullWidths: { tasks: 32, agents: 32, commit: 0, stop: 0 },
		});
		expect([...unmeasured.full]).toEqual(['tasks', 'agents']);
	});

	it('spends spare width on counts before large stats', () => {
		expect([...measure(192).full]).toEqual([]);
		expect([...measure(208).full]).toEqual(['tasks', 'agents']);
		expect(measure(405.99).full.has('commit')).toBe(false);
		expect(measure(406).full.has('commit')).toBe(true);
	});

	it('preserves Stop, tasks and status while loading', () => {
		expect(measure(264, processing, true).folded.size).toBe(0);
		expect([...measure(263.99, processing, true).folded]).toEqual(['commit', 'agents']);
		expect(measure(159, processing, true).hideLoader).toBe(true);
		expect(measure(160, processing, true).hideLoader).toBe(false);
	});

	it('never replaces a single foldable action with a menu', () => {
		expect(measure(96, { ...processing, agents: false }).folded.size).toBe(0);
		expect([...measure(100, { ...idle, branch: false, commit: false }).folded]).toEqual(['path', 'agents']);
	});
});
