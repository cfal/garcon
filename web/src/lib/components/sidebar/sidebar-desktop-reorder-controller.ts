import {
	dropTargetForElements,
	monitorForElements,
	type ElementEventPayloadMap,
} from '@atlaskit/pragmatic-drag-and-drop/adapter/element-adapter';
import { isSidebarChatDragData, type SidebarChatDragData } from './sidebar-pragmatic-dnd';

export interface SidebarDragPointer {
	x: number;
	y: number;
	live: boolean;
}

export function bindSidebarDesktopReorder(
	dropContainer: HTMLElement,
	options: {
		instanceId: symbol;
		canReorder(chatId: string): boolean;
		preview(pointer: SidebarDragPointer): void;
		finish(source: SidebarChatDragData): void;
	},
): () => void {
	function accepts(data: unknown): data is SidebarChatDragData {
		return isSidebarChatDragData(data) && data.instanceId === options.instanceId;
	}
	let started = false;
	let pointer: SidebarDragPointer | null = null;
	function move(next: SidebarDragPointer) {
		if (pointer && pointer.x === next.x && pointer.y === next.y && pointer.live === next.live)
			return;
		pointer = next;
		if (started) options.preview(next);
	}
	function reset() {
		started = false;
		pointer = null;
	}
	function currentPointer({ location }: ElementEventPayloadMap['onDrag']): SidebarDragPointer {
		const { input, dropTargets } = location.current;
		return {
			x: input.clientX,
			y: input.clientY,
			live: dropTargets.some(({ element }) => element === dropContainer),
		};
	}
	const stopDropTarget = dropTargetForElements({
		element: dropContainer,
		getData({ input }) {
			move({ x: input.clientX, y: input.clientY, live: true });
			return {};
		},
		getDropEffect: () => 'move',
		canDrop: ({ source }) => accepts(source.data) && options.canReorder(source.data.chatId),
	});
	const stopMonitor = monitorForElements({
		canMonitor: ({ source }) => accepts(source.data),
		onDragStart() {
			started = true;
			if (pointer) options.preview(pointer);
		},
		onDropTargetChange(event) {
			move(currentPointer(event));
		},
		onDrop(event) {
			reset();
			if (!accepts(event.source.data)) return;
			options.preview(currentPointer(event));
			options.finish(event.source.data);
		},
	});
	return () => {
		reset();
		stopMonitor();
		stopDropTarget();
	};
}
