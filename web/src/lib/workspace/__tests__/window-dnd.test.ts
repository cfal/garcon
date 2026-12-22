import { afterEach, describe, expect, it, vi } from 'vitest';
import { resolveWorkspaceWindowDropZone } from '../window-drop-geometry.js';
import { createWorkspaceLayoutStore, reduceWorkspaceLayout } from '../workspace-layout.svelte.js';
import {
	resolveWorkspaceWindowCenterDropResult,
	WorkspaceWindowDndController,
} from '../window-dnd.svelte.js';
import {
	WORKSPACE_WINDOW_RESOURCE_CEILING,
	portableSingletonDescriptor,
	workflowRunSurface,
	type WorkspaceLayoutMutation,
	type WorkspaceWindowId,
} from '../surface-types.js';
import { resolveUnmeasuredWorkspaceSplit } from './workspace-geometry-test-fixtures.js';

function dragEvent(
	type: string,
	currentTarget: HTMLElement,
	options: { clientX?: number; clientY?: number; relatedTarget?: EventTarget | null } = {},
): DragEvent {
	const event = new DragEvent(type, {
		bubbles: true,
		cancelable: true,
		dataTransfer: new DataTransfer(),
	});
	Object.defineProperties(event, {
		clientX: { value: options.clientX ?? 0 },
		clientY: { value: options.clientY ?? 0 },
		...('relatedTarget' in options ? { relatedTarget: { value: options.relatedTarget } } : {}),
	});
	Object.defineProperty(event, 'currentTarget', { value: currentTarget });
	return event;
}

function windowElement(windowId: WorkspaceWindowId): HTMLElement {
	const element = document.createElement('div');
	element.dataset.workspaceWindowId = windowId;
	element.getBoundingClientRect = () =>
		({
			x: 0,
			y: 0,
			left: 0,
			top: 0,
			right: 100,
			bottom: 100,
			width: 100,
			height: 100,
			toJSON: () => ({}),
		}) as DOMRect;
	document.body.append(element);
	return element;
}

function twoWindowLayout() {
	const layout = createWorkspaceLayoutStore();
	layout.publish(
		layout.revision,
		reduceWorkspaceLayout(layout.snapshot, [
			{
				type: 'register-surface',
				surface: portableSingletonDescriptor('git'),
				windowId: 'window-main',
			},
		]),
	);
	return layout;
}

afterEach(() => {
	document.body.replaceChildren();
});

describe('workspace split targets', () => {
	it.each([
		[30, 50, 'left'],
		[70, 50, 'right'],
		[50, 30, 'top'],
		[50, 70, 'bottom'],
		[35, 65, 'center'],
		[90, 20, 'right'],
		[20, 10, 'top'],
		[20, 20, 'top'],
		[10, 80, 'left'],
		[80, 90, 'bottom'],
	] as const)('selects the nearest edge or center at (%i%%, %i%%)', (x, y, zone) => {
		const rect = new DOMRect(300, 100, 900, 300);
		expect(resolveWorkspaceWindowDropZone(rect, 300 + x * 9, 100 + y * 3)).toBe(zone);
	});
});

describe('WorkspaceWindowDndController', () => {
	it('keeps the same tab target across repeated dragovers and reads direction once per drag', () => {
		const dnd = new WorkspaceWindowDndController(
			twoWindowLayout(),
			resolveUnmeasuredWorkspaceSplit,
		);
		const tab = windowElement('window-main');
		const getStyle = vi.spyOn(globalThis, 'getComputedStyle');
		try {
			dnd.beginSurfaceTabDrag('singleton:git', 'window-main', 1, dragEvent('dragstart', tab));
			const dragOver = (x: number) =>
				dnd.handleTabDragOver(
					'window-main',
					'chat-view:window-main',
					dragEvent('dragover', tab, { clientX: x }),
				);
			dragOver(20);
			const target = dnd.activeTarget;
			expect(target).toMatchObject({ kind: 'tab', position: 'before' });
			dragOver(30);
			expect(dnd.activeTarget).toBe(target);
			dragOver(80);
			expect(dnd.activeTarget).toMatchObject({ kind: 'tab', position: 'after' });
			expect(getStyle).toHaveBeenCalledTimes(1);
		} finally {
			getStyle.mockRestore();
		}
	});
	it('routes sidebar drops to a registered content surface without replacing a workspace chat', () => {
		const dnd = new WorkspaceWindowDndController(
			twoWindowLayout(),
			resolveUnmeasuredWorkspaceSplit,
		);
		const destination = windowElement('window-main');
		const drop = vi.fn();
		const unregister = dnd.registerChatDropTarget('window-main', destination, drop);
		dnd.beginChatDrag('chat-a');
		expect(dnd.hasChatDropTarget('window-main')).toBe(true);
		dnd.handleWindowDragOver(
			'window-main',
			dragEvent('dragover', destination, { clientX: 50, clientY: 50 }),
		);
		expect(dnd.activeTarget).toBeNull();
		expect(
			dnd.handleWindowDrop(
				'window-main',
				dragEvent('drop', destination, { clientX: 50, clientY: 50 }),
			),
		).toBeNull();
		expect(drop).toHaveBeenCalledWith('chat-a', { x: 50, y: 50 });
		expect(dnd.payload).toBeNull();
		unregister();
		dnd.beginChatDrag('chat-b');
		expect(dnd.hasChatDropTarget('window-main')).toBe(false);
		expect(
			dnd.handleWindowDrop(
				'window-main',
				dragEvent('drop', destination, { clientX: 50, clientY: 50 }),
			),
		).toMatchObject({ payload: { kind: 'chat', chatId: 'chat-b' } });
	});

	it('keeps a replacement content target when an old presentation unmounts', () => {
		const dnd = new WorkspaceWindowDndController(
			twoWindowLayout(),
			resolveUnmeasuredWorkspaceSplit,
		);
		const destination = windowElement('window-main');
		const old = dnd.registerChatDropTarget('window-main', destination, () => {});
		const drop = vi.fn();
		dnd.registerChatDropTarget('window-main', destination, drop);
		old();
		dnd.beginChatDrag('chat-a');
		dnd.handleWindowDrop(
			'window-main',
			dragEvent('drop', destination, { clientX: 50, clientY: 50 }),
		);
		expect(drop).toHaveBeenCalledTimes(1);
	});

	it('returns a surface move and center destination before clearing drag state', () => {
		const layout = twoWindowLayout();
		const dnd = new WorkspaceWindowDndController(layout, resolveUnmeasuredWorkspaceSplit);
		const source = windowElement('window-main');
		const destination = windowElement('window-files');
		dnd.beginSurfaceTabDrag('singleton:git', 'window-main', 1, dragEvent('dragstart', source));
		dnd.handleWindowDragOver(
			'window-files',
			dragEvent('dragover', destination, { clientX: 50, clientY: 50 }),
		);

		expect(
			dnd.handleWindowDrop(
				'window-files',
				dragEvent('drop', destination, { clientX: 50, clientY: 50 }),
			),
		).toMatchObject({
			payload: { kind: 'surface-tab', surfaceId: 'singleton:git' },
			target: { kind: 'window', windowId: 'window-files', zone: 'center' },
		});
		expect(dnd.payload).toBeNull();
		expect(dnd.activeTarget).toBeNull();
	});

	it('classifies Chat center drops by destination ownership', () => {
		const chatlessDestination = twoWindowLayout();
		const surfacePayload = {
			kind: 'surface-tab',
			surfaceId: 'chat-view:window-main',
			sourceWindowId: 'window-main',
			sourceIndex: 0,
		} as const;
		expect(
			resolveWorkspaceWindowCenterDropResult(
				chatlessDestination.snapshot,
				surfacePayload,
				'window-files',
			),
		).toBe('add-tab');
		expect(
			resolveWorkspaceWindowCenterDropResult(
				chatlessDestination.snapshot,
				{ kind: 'chat', chatId: 'chat-c', source: 'chat-list' },
				'window-files',
			),
		).toBe('add-tab');

		const occupiedDestination = createWorkspaceLayoutStore();
		occupiedDestination.publish(
			occupiedDestination.revision,
			reduceWorkspaceLayout(occupiedDestination.snapshot, [
				{ type: 'set-window-chat', windowId: 'window-main', chatId: 'chat-a' },
				{
					type: 'open-chat-in-new-window',
					chatId: 'chat-b',
					targetWindowId: 'window-main',
					edge: 'right',
					newWindowId: 'window-chat',
					partitionId: 'partition-chat',
				},
			]),
		);
		expect(
			resolveWorkspaceWindowCenterDropResult(
				occupiedDestination.snapshot,
				surfacePayload,
				'window-chat',
			),
		).toBe('replace-chat');
		expect(
			resolveWorkspaceWindowCenterDropResult(
				occupiedDestination.snapshot,
				{ kind: 'chat', chatId: 'chat-c', source: 'chat-list' },
				'window-chat',
			),
		).toBe('replace-chat');
	});

	it('previews center drops by the conversation type the drop displaces', () => {
		const showRun = createWorkspaceLayoutStore();
		showRun.publish(
			showRun.revision,
			reduceWorkspaceLayout(showRun.snapshot, [
				{
					type: 'register-surface',
					surface: workflowRunSurface('run-a'),
					windowId: 'window-files',
				},
			]),
		);
		const runTab = {
			kind: 'surface-tab',
			surfaceId: 'workflow-run:run-a',
			sourceWindowId: 'window-files',
			sourceIndex: 0,
		} as const;
		const chatTab = {
			kind: 'surface-tab',
			surfaceId: 'chat-view:window-main',
			sourceWindowId: 'window-main',
			sourceIndex: 0,
		} as const;
		const incoming = [
			{ kind: 'chat', chatId: 'chat-c', source: 'chat-list' },
			{ kind: 'workflow-run', runId: 'run-c', source: 'chat-list' },
		] as const;
		expect(resolveWorkspaceWindowCenterDropResult(showRun.snapshot, runTab, 'window-main')).toBe(
			'replace-chat',
		);
		for (const payload of incoming) {
			expect(resolveWorkspaceWindowCenterDropResult(showRun.snapshot, payload, 'window-main')).toBe(
				'replace-chat',
			);
			expect(
				resolveWorkspaceWindowCenterDropResult(showRun.snapshot, payload, 'window-files'),
			).toBe('replace-run');
		}
		expect(resolveWorkspaceWindowCenterDropResult(showRun.snapshot, chatTab, 'window-files')).toBe(
			'replace-run',
		);

		const otherRun = {
			kind: 'surface-tab',
			surfaceId: 'workflow-run:run-b',
			sourceWindowId: 'window-git',
			sourceIndex: 0,
		} as const;
		const twoRuns = createWorkspaceLayoutStore();
		twoRuns.publish(
			twoRuns.revision,
			reduceWorkspaceLayout(twoRuns.snapshot, [
				{
					type: 'register-surface',
					surface: workflowRunSurface('run-a'),
					windowId: 'window-files',
				},
				{
					type: 'register-surface-in-new-window',
					surface: workflowRunSurface('run-b'),
					targetWindowId: 'window-main',
					edge: 'right',
					newWindowId: 'window-git',
					partitionId: 'partition-git',
				},
			]),
		);
		expect(resolveWorkspaceWindowCenterDropResult(twoRuns.snapshot, otherRun, 'window-files')).toBe(
			'replace-run',
		);
		expect(resolveWorkspaceWindowCenterDropResult(twoRuns.snapshot, runTab, 'window-git')).toBe(
			'replace-run',
		);
		for (const payload of incoming) {
			expect(
				resolveWorkspaceWindowCenterDropResult(twoRuns.snapshot, payload, 'window-files'),
			).toBe('replace-run');
		}

		const conversationless = createWorkspaceLayoutStore();
		conversationless.publish(
			conversationless.revision,
			reduceWorkspaceLayout(conversationless.snapshot, [
				{
					type: 'register-surface-in-new-window',
					surface: portableSingletonDescriptor('git'),
					targetWindowId: 'window-main',
					edge: 'right',
					newWindowId: 'window-git',
					partitionId: 'partition-git',
				},
			]),
		);
		expect(
			resolveWorkspaceWindowCenterDropResult(conversationless.snapshot, runTab, 'window-git'),
		).toBe('add-tab');
		for (const payload of incoming) {
			expect(
				resolveWorkspaceWindowCenterDropResult(conversationless.snapshot, payload, 'window-git'),
			).toBe('add-tab');
		}
	});

	it('blocks opening the sole tab from a window beside itself', () => {
		const layout = twoWindowLayout();
		const dnd = new WorkspaceWindowDndController(layout, resolveUnmeasuredWorkspaceSplit);
		const filesWindow = windowElement('window-files');
		dnd.beginSurfaceTabDrag(
			'singleton:files',
			'window-files',
			0,
			dragEvent('dragstart', filesWindow),
		);
		dnd.handleWindowDragOver(
			'window-files',
			dragEvent('dragover', filesWindow, { clientX: 5, clientY: 50 }),
		);

		expect(dnd.activeTarget).toMatchObject({
			kind: 'window',
			zone: 'left',
			blockedReason: 'same-window',
		});
	});

	it('maps a sidebar Chat drag to the center target', () => {
		const layout = createWorkspaceLayoutStore();
		const dnd = new WorkspaceWindowDndController(layout, resolveUnmeasuredWorkspaceSplit);
		const target = windowElement('window-main');
		dnd.beginChatDrag('chat-a');
		dnd.handleWindowDragOver(
			'window-main',
			dragEvent('dragover', target, { clientX: 50, clientY: 50 }),
		);

		expect(dnd.activeTarget).toEqual({
			kind: 'window',
			windowId: 'window-main',
			zone: 'center',
			blockedReason: undefined,
		});
		expect(
			dnd.handleWindowDrop('window-main', dragEvent('drop', target, { clientX: 50, clientY: 50 })),
		).toMatchObject({
			payload: { kind: 'chat', chatId: 'chat-a' },
			target: { kind: 'window', windowId: 'window-main', zone: 'center' },
		});
	});

	it('blocks Chat edges but keeps the center available at the resource ceiling', () => {
		const layout = createWorkspaceLayoutStore();
		const newWindows = Array.from(
			{ length: WORKSPACE_WINDOW_RESOURCE_CEILING - 2 },
			(_, index): WorkspaceLayoutMutation => ({
				type: 'open-chat-in-new-window',
				chatId: `capacity-chat-${index}`,
				targetWindowId: 'window-main',
				edge: 'right',
				newWindowId: `window-${index + 2}`,
				partitionId: `partition-${index + 2}`,
			}),
		);
		layout.publish(layout.revision, reduceWorkspaceLayout(layout.snapshot, newWindows));
		const dnd = new WorkspaceWindowDndController(layout, resolveUnmeasuredWorkspaceSplit);
		const target = windowElement('window-main');
		dnd.beginChatDrag('chat-a');
		dnd.handleWindowDragOver(
			'window-main',
			dragEvent('dragover', target, { clientX: 5, clientY: 50 }),
		);

		expect(dnd.activeTarget).toMatchObject({ blockedReason: 'resource-ceiling' });
		dnd.handleWindowDragOver(
			'window-main',
			dragEvent('dragover', target, { clientX: 50, clientY: 50 }),
		);
		expect(dnd.activeTarget).toEqual({
			kind: 'window',
			windowId: 'window-main',
			zone: 'center',
			blockedReason: undefined,
		});
	});

	it.each(['chat', 'run'] as const)(
		'rechecks %s reuse before applying stale edge admission',
		(kind) => {
			const layout = createWorkspaceLayoutStore();
			const resolveSplitAdmission = () => ({ allowed: false, reason: 'resource-ceiling' }) as const;
			const dnd = new WorkspaceWindowDndController(layout, resolveSplitAdmission);
			const target = windowElement('window-files');
			if (kind === 'chat') dnd.beginChatDrag('chat-a');
			else dnd.beginWorkflowRunDrag('run-a');
			dnd.handleWindowDragOver(
				'window-files',
				dragEvent('dragover', target, { clientX: 5, clientY: 50 }),
			);
			expect(dnd.activeTarget).toMatchObject({ zone: 'left', blockedReason: 'resource-ceiling' });

			layout.publish(
				layout.revision,
				reduceWorkspaceLayout(layout.snapshot, [
					kind === 'chat'
						? { type: 'set-window-chat', windowId: 'window-main', chatId: 'chat-a' }
						: ({
								type: 'register-surface',
								surface: workflowRunSurface('run-a'),
								windowId: 'window-main',
							} as const),
				]),
			);

			expect(dnd.activeTarget).toMatchObject({ blockedReason: 'resource-ceiling' });
			expect(
				dnd.handleWindowDrop(
					'window-files',
					dragEvent('drop', target, { clientX: 5, clientY: 50 }),
				),
			).toMatchObject({
				payload:
					kind === 'chat'
						? { kind: 'chat', chatId: 'chat-a' }
						: { kind: 'workflow-run', runId: 'run-a' },
				target: { zone: 'left', blockedReason: undefined },
			});
		},
	);

	it('preserves edge-specific admission while leaving center drops available', () => {
		const layout = createWorkspaceLayoutStore();
		const dnd = new WorkspaceWindowDndController(layout, (_snapshot, request) =>
			request.edge === 'top' ? { allowed: true } : { allowed: false, reason: 'too-small' },
		);
		const target = windowElement('window-main');
		dnd.beginChatDrag('chat-a');

		dnd.handleWindowDragOver(
			'window-main',
			dragEvent('dragover', target, { clientX: 5, clientY: 50 }),
		);
		expect(dnd.activeTarget).toMatchObject({ zone: 'left', blockedReason: 'too-small' });

		dnd.handleWindowDragOver(
			'window-main',
			dragEvent('dragover', target, { clientX: 50, clientY: 5 }),
		);
		expect(dnd.activeTarget).toMatchObject({ zone: 'top', blockedReason: undefined });

		dnd.handleWindowDragOver(
			'window-main',
			dragEvent('dragover', target, { clientX: 50, clientY: 50 }),
		);
		expect(dnd.activeTarget).toMatchObject({ zone: 'center', blockedReason: undefined });
	});

	it('removes stale edge targets when admission is inapplicable', () => {
		const layout = createWorkspaceLayoutStore();
		const dnd = new WorkspaceWindowDndController(layout, () => null);
		const target = windowElement('window-main');
		const event = dragEvent('dragover', target, { clientX: 5, clientY: 50 });
		dnd.beginChatDrag('chat-a');

		dnd.handleWindowDragOver('window-main', event);

		expect(dnd.activeTarget).toBeNull();
	});

	it('ignores a late leave from a previous window', () => {
		const dnd = new WorkspaceWindowDndController(
			twoWindowLayout(),
			resolveUnmeasuredWorkspaceSplit,
		);
		const previous = windowElement('window-main');
		const next = windowElement('window-files');
		dnd.beginChatDrag('chat-a');
		dnd.handleWindowDragOver(
			'window-files',
			dragEvent('dragover', next, { clientX: 70, clientY: 50 }),
		);
		dnd.handleWindowDragLeave(
			'window-main',
			dragEvent('dragleave', previous, { relatedTarget: next }),
		);
		expect(dnd.activeTarget).toMatchObject({ windowId: 'window-files', zone: 'right' });
	});

	it('keeps the active target when a null dragleave target remains inside the window', () => {
		const layout = createWorkspaceLayoutStore();
		const dnd = new WorkspaceWindowDndController(layout, resolveUnmeasuredWorkspaceSplit);
		const target = windowElement('window-main');
		dnd.beginChatDrag('chat-a');
		dnd.handleWindowDragOver(
			'window-main',
			dragEvent('dragover', target, { clientX: 50, clientY: 50 }),
		);

		dnd.handleWindowDragLeave(
			'window-main',
			dragEvent('dragleave', target, {
				clientX: 50,
				clientY: 50,
				relatedTarget: null,
			}),
		);

		expect(dnd.activeTarget).toMatchObject({ kind: 'window', windowId: 'window-main' });
	});

	it('clears the active target when a null dragleave target is outside the window', () => {
		const layout = createWorkspaceLayoutStore();
		const dnd = new WorkspaceWindowDndController(layout, resolveUnmeasuredWorkspaceSplit);
		const target = windowElement('window-main');
		dnd.beginChatDrag('chat-a');
		dnd.handleWindowDragOver(
			'window-main',
			dragEvent('dragover', target, { clientX: 50, clientY: 50 }),
		);

		dnd.handleWindowDragLeave(
			'window-main',
			dragEvent('dragleave', target, {
				clientX: 110,
				clientY: 50,
				relatedTarget: null,
			}),
		);

		expect(dnd.activeTarget).toBeNull();
	});

	it('resolves tab-strip drops to an exact destination index', () => {
		const layout = twoWindowLayout();
		const dnd = new WorkspaceWindowDndController(layout, resolveUnmeasuredWorkspaceSplit);
		const source = windowElement('window-main');
		const chatTab = document.createElement('button');
		chatTab.getBoundingClientRect = () => new DOMRect(100, 0, 80, 32);
		document.body.append(chatTab);
		dnd.beginSurfaceTabDrag('singleton:git', 'window-main', 1, dragEvent('dragstart', source));
		dnd.handleTabDragOver(
			'window-main',
			'chat-view:window-main',
			dragEvent('dragover', chatTab, { clientX: 105, clientY: 16 }),
		);

		expect(
			dnd.handleTabDrop(
				'window-main',
				'chat-view:window-main',
				dragEvent('drop', chatTab, { clientX: 105, clientY: 16 }),
			),
		).toMatchObject({
			payload: { surfaceId: 'singleton:git' },
			target: { kind: 'tab', windowId: 'window-main', index: 0, position: 'before' },
		});
	});

	it('routes run drags to window zones and never to chat content or tab drop targets', () => {
		const layout = twoWindowLayout();
		const dnd = new WorkspaceWindowDndController(layout, (_snapshot, request) =>
			request.edge === 'left' ? { allowed: false, reason: 'too-small' } : { allowed: true },
		);
		const pane = windowElement('window-main');
		const contentDrop = vi.fn();
		const tab = document.createElement('button');
		tab.getBoundingClientRect = () => new DOMRect(100, 0, 80, 32);
		document.body.append(tab);

		dnd.beginChatDrag('chat-a');
		dnd.handleWindowDragOver(
			'window-main',
			dragEvent('dragover', pane, { clientX: 50, clientY: 50 }),
		);
		expect(dnd.activeTarget).not.toBeNull();
		dnd.beginWorkflowRunDrag('run-a');
		dnd.registerChatDropTarget('window-main', pane, contentDrop);
		expect(dnd.payload).toEqual({ kind: 'workflow-run', runId: 'run-a', source: 'chat-list' });
		expect(dnd.activeTarget).toBeNull();
		expect(dnd.hasRunPlacement('run-a')).toBe(false);
		expect(dnd.hasChatDropTarget('window-main')).toBe(false);

		dnd.handleTabDragOver('window-main', 'chat-view:window-main', dragEvent('dragover', tab));
		expect(
			dnd.handleTabDrop('window-main', 'chat-view:window-main', dragEvent('drop', tab)),
		).toBeNull();
		expect(dnd.activeTarget).toBeNull();

		dnd.handleWindowDragOver(
			'window-main',
			dragEvent('dragover', pane, { clientX: 50, clientY: 50 }),
		);
		expect(dnd.activeTarget).toEqual({
			kind: 'window',
			windowId: 'window-main',
			zone: 'center',
			blockedReason: undefined,
		});
		dnd.handleWindowDragOver(
			'window-main',
			dragEvent('dragover', pane, { clientX: 5, clientY: 50 }),
		);
		expect(dnd.activeTarget).toMatchObject({ zone: 'left', blockedReason: 'too-small' });
		expect(
			dnd.handleWindowDrop('window-main', dragEvent('drop', pane, { clientX: 5, clientY: 50 })),
		).toBeNull();

		dnd.beginWorkflowRunDrag('run-a');
		expect(
			dnd.handleWindowDrop('window-main', dragEvent('drop', pane, { clientX: 50, clientY: 50 })),
		).toMatchObject({
			payload: { kind: 'workflow-run', runId: 'run-a' },
			target: { kind: 'window', zone: 'center' },
		});
		expect(contentDrop).not.toHaveBeenCalled();
		expect(dnd.payload).toBeNull();
	});

	it('distinguishes unplaced run surfaces from runs placed in a window', () => {
		const layout = createWorkspaceLayoutStore();
		layout.publish(
			layout.revision,
			reduceWorkspaceLayout(layout.snapshot, [
				{ type: 'register-surface', surface: workflowRunSurface('run-unplaced') },
				{
					type: 'register-surface',
					surface: workflowRunSurface('run-placed'),
					windowId: 'window-main',
				},
			]),
		);
		const dnd = new WorkspaceWindowDndController(layout, resolveUnmeasuredWorkspaceSplit);
		expect(dnd.hasRunPlacement('run-placed')).toBe(true);
		expect(dnd.hasRunPlacement('run-unplaced')).toBe(false);
		expect(dnd.hasRunPlacement('run-missing')).toBe(false);
	});

	it('writes only an opaque marker to native transfer data', () => {
		const layout = twoWindowLayout();
		const dnd = new WorkspaceWindowDndController(layout, resolveUnmeasuredWorkspaceSplit);
		const event = dragEvent('dragstart', windowElement('window-main'));
		dnd.beginSurfaceTabDrag('singleton:git', 'window-main', 1, event);

		const serialized = Array.from(event.dataTransfer?.types ?? [])
			.map((type) => event.dataTransfer?.getData(type) ?? '')
			.join('|');
		expect(serialized).not.toContain('singleton:git');
		expect(serialized).not.toContain('window-main');
	});
});
