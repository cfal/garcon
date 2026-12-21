import { describe, expect, it } from 'vitest';
import { resolveWorkspaceWindowInlineAddActionCount } from '../workspace-window-add-layout.js';

describe('resolveWorkspaceWindowInlineAddActionCount', () => {
	it('keeps every action in the menu until tab measurements are available', () => {
		expect(
			resolveWorkspaceWindowInlineAddActionCount({
				measure: null,
				eligibleCount: 4,
			}),
		).toBe(0);
	});

	it('uses only width left after every full tab title', () => {
		expect(
			resolveWorkspaceWindowInlineAddActionCount({
				measure: { naturalWidth: 200, viewportWidth: 318, controlsWidth: 28 },
				eligibleCount: 5,
			}),
		).toBe(3);
	});

	it('admits an action prefix at the exact boundary with an overflow menu', () => {
		expect(
			resolveWorkspaceWindowInlineAddActionCount({
				measure: { naturalWidth: 200, viewportWidth: 260, controlsWidth: 28 },
				eligibleCount: 4,
			}),
		).toBe(2);
	});

	it('accounts for enlarged titlebar controls', () => {
		expect(
			resolveWorkspaceWindowInlineAddActionCount({
				measure: { naturalWidth: 200, viewportWidth: 260, controlsWidth: 34 },
				eligibleCount: 4,
				controlWidthPx: 34,
			}),
		).toBe(1);
	});

	it('clamps spare capacity to the eligible action count', () => {
		expect(
			resolveWorkspaceWindowInlineAddActionCount({
				measure: { naturalWidth: 100, viewportWidth: 1_000, controlsWidth: 28 },
				eligibleCount: 3,
			}),
		).toBe(3);
	});

	it('remains stable after inline actions consume the viewport slack', () => {
		expect(
			resolveWorkspaceWindowInlineAddActionCount({
				measure: { naturalWidth: 200, viewportWidth: 200, controlsWidth: 118 },
				eligibleCount: 5,
			}),
		).toBe(3);
	});

	it('removes every inline action when full tabs exceed the shared width', () => {
		expect(
			resolveWorkspaceWindowInlineAddActionCount({
				measure: { naturalWidth: 320, viewportWidth: 200, controlsWidth: 88 },
				eligibleCount: 4,
			}),
		).toBe(0);
	});

	it('recovers when shrinking below the current inline control width', () => {
		expect(
			resolveWorkspaceWindowInlineAddActionCount({
				measure: { naturalWidth: 100, viewportWidth: 0, controlsWidth: 238 },
				eligibleCount: 8,
			}),
		).toBe(0);
	});

	it('uses the removed menu button slot when every action can be inline', () => {
		expect(
			resolveWorkspaceWindowInlineAddActionCount({
				measure: { naturalWidth: 200, viewportWidth: 288, controlsWidth: 28 },
				eligibleCount: 3,
			}),
		).toBe(3);
	});

	it('replaces overflow with the final two controls at the six-action boundary', () => {
		for (const [viewportWidth, expected] of [
			[349, 4],
			[350, 6],
			[351, 6],
		]) {
			expect(
				resolveWorkspaceWindowInlineAddActionCount({
					measure: { naturalWidth: 200, viewportWidth, controlsWidth: 28 },
					eligibleCount: 6,
				}),
			).toBe(expected);
		}
	});
});
