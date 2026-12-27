import { it, expect, vi } from 'vitest';
import { attachSidebarNativeDragPreview } from '../sidebar-drag-preview';
vi.mock('@atlaskit/pragmatic-drag-and-drop/utils/set-custom-native-drag-preview', () => ({
	setCustomNativeDragPreview: ({
		render,
		getOffset,
		nativeSetDragImage,
	}: {
		render: (arg: { container: HTMLElement }) => void;
		getOffset: (arg: { container: HTMLElement }) => { x: number; y: number };
		nativeSetDragImage: (element: HTMLElement, x: number, y: number) => void;
	}) => {
		const container = document.createElement('div');
		render({ container });
		const offset = getOffset({ container });
		nativeSetDragImage(container, offset.x, offset.y);
	},
}));
it.each(['left', 'right'] as const)('renders a compact safe title on the %s dock', (dockSide) => {
	const title = '<b>Chat</b>';
	const image = vi.fn();
	attachSidebarNativeDragPreview({ title, dockSide, nativeSetDragImage: image });
	const container: HTMLElement = image.mock.calls[0][0];
	expect(container.dir).toBe(dockSide === 'right' ? 'rtl' : 'ltr');
	expect(container.textContent).toBe(title);
	expect(container.querySelector('b')).toBeNull();
	expect(container.firstElementChild?.classList.contains('truncate')).toBe(true);
	expect(container.firstElementChild?.classList.contains('max-w-[240px]')).toBe(true);
});
