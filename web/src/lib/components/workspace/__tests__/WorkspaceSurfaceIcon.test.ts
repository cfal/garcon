import { cleanup, render } from '@testing-library/svelte';
import { afterEach, describe, expect, it } from 'vitest';
import type { ActiveSurfaceKind } from '$lib/workspace/surface-types.js';
import WorkspaceSurfaceIcon from '../WorkspaceSurfaceIcon.svelte';
import { SURFACE_KINDS_UNDER_TEST } from '$lib/workspace/__tests__/surface-kind-behaviour-fixtures.js';

const ICONS = {
	chat: 'message-square',
	terminal: 'square-terminal',
	'terminal-launcher': 'square-terminal',
	git: 'git-branch',
	files: 'files',
	file: 'file-code',
	browser: 'globe',
	'git-history': 'history',
	'git-compare': 'git-compare-arrows',
	tickets: 'tickets',
	commit: 'git-commit-horizontal',
	'pull-requests': 'git-pull-request',
	'chat-map': 'waypoints',
	'chat-canvas': 'panels-top-left',
	'chat-board': 'columns-3',
	usage: 'chart-spline',
	'workflow-editor': 'workflow',
	'workflow-run': 'activity',
} satisfies Record<ActiveSurfaceKind, string>;

const iconCases = SURFACE_KINDS_UNDER_TEST.map((kind) => ({ kind, icon: ICONS[kind] }));

afterEach(cleanup);

describe('WorkspaceSurfaceIcon', () => {
	it.each(iconCases)('draws the $icon icon for $kind', ({ kind, icon }) => {
		const { container } = render(WorkspaceSurfaceIcon, { kind });

		expect(container.querySelector('svg')?.classList.contains(`lucide-${icon}`)).toBe(true);
	});

	it('sizes itself through Tailwind classes unless a size is given', async () => {
		const { container, rerender } = render(WorkspaceSurfaceIcon, { kind: 'git' });
		const svg = container.querySelector('svg');

		expect(svg?.classList.contains('h-3.5')).toBe(true);
		expect(svg?.classList.contains('w-3.5')).toBe(true);
		expect(svg?.classList.contains('shrink-0')).toBe(true);

		await rerender({ kind: 'git', size: 16 });

		expect(container.querySelector('svg')?.getAttribute('width')).toBe('16');
		expect(container.querySelector('svg')?.classList.contains('shrink-0')).toBe(true);
		expect(container.querySelector('svg')?.classList.contains('h-3.5')).toBe(false);
	});
});
