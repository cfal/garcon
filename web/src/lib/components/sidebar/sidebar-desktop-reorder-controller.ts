import {
	dropTargetForElements,
	monitorForElements,
	type ElementEventBasePayload,
} from '@atlaskit/pragmatic-drag-and-drop/adapter/element-adapter';
import type { DropTargetRecord, Input } from '@atlaskit/pragmatic-drag-and-drop/types';
import { isSidebarChatDragData, type SidebarChatDragData } from './sidebar-pragmatic-dnd';

type DropHandler = (
	source: SidebarChatDragData,
	dropTargets: DropTargetRecord[],
	input: Input,
) => void;

export function bindSidebarDesktopReorder(
	viewport: HTMLElement,
	options: {
		instanceId: symbol;
		canReorder(): boolean;
		preview: DropHandler;
		finish: DropHandler;
	},
): () => void {
	const stopDropTarget = dropTargetForElements({
		element: viewport,
		canDrop: ({ source }) =>
			options.canReorder() &&
			isSidebarChatDragData(source.data) &&
			source.data.instanceId === options.instanceId,
	});
	const relay =
		(handle: DropHandler) =>
		({ source, location }: ElementEventBasePayload): void => {
			if (!isSidebarChatDragData(source.data)) return;
			handle(source.data, location.current.dropTargets, location.current.input);
		};
	const stopMonitor = monitorForElements({
		canMonitor: ({ source }) =>
			isSidebarChatDragData(source.data) && source.data.instanceId === options.instanceId,
		onDrag: relay(options.preview),
		onDropTargetChange: relay(options.preview),
		onDrop: relay(options.finish),
	});
	return () => {
		stopMonitor();
		stopDropTarget();
	};
}

export function bindSidebarAutoScroll(
	viewport: HTMLElement,
	instanceId: symbol,
	canReorder: () => boolean,
): () => void {
	let disposed = false;
	let cleanupAutoScroll: (() => void) | undefined;
	void import('@atlaskit/pragmatic-drag-and-drop-auto-scroll/element').then(
		({ autoScrollForElements }) => {
			if (disposed) return;
			cleanupAutoScroll = autoScrollForElements({
				element: viewport,
				canScroll: ({ source }) =>
					canReorder() &&
					isSidebarChatDragData(source.data) &&
					source.data.instanceId === instanceId,
				getAllowedAxis: () => 'vertical',
			});
		},
	);
	return () => {
		disposed = true;
		cleanupAutoScroll?.();
	};
}
