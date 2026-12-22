import { describe, expect, it } from 'vitest';
import { canonicalWorkspaceSnapshot } from '$lib/workspace/canonical-layout.js';
import { reduceWorkspaceLayout } from '$lib/workspace/workspace-layout.svelte.js';
import {
	chatViewSurfaceId,
	workflowRunSurface,
	WORKSPACE_WINDOW_RESOURCE_CEILING,
} from '$lib/workspace/surface-types.js';
import { collectWindowNodes } from '$lib/workspace/window-tree.js';
import { retainedChatSurfaceIds } from '../retained-chat-surfaces.js';

describe('retainedChatSurfaceIds', () => {
	it('includes the canonical chat surface of every window in a nested desktop tree', () => {
		const initial = reduceWorkspaceLayout(canonicalWorkspaceSnapshot(), [
			{ type: 'set-window-chat', windowId: 'window-main', chatId: 'chat-a' },
			{
				type: 'open-chat-in-new-window',
				chatId: 'chat-b',
				targetWindowId: 'window-main',
				edge: 'bottom',
				newWindowId: 'window-bottom',
				partitionId: 'partition-bottom',
			},
		]);

		const ids = retainedChatSurfaceIds(initial);

		expect(ids).toEqual(
			new Set(
				collectWindowNodes(initial.desktopRoot).map((workspaceWindow) =>
					chatViewSurfaceId(workspaceWindow.id),
				),
			),
		);
		expect(ids.has(chatViewSurfaceId('window-main'))).toBe(true);
		expect(ids.has(chatViewSurfaceId('window-bottom'))).toBe(true);
		expect(ids.has(chatViewSurfaceId('window-files'))).toBe(true);
	});

	it('keeps a window chat surface while a run occupies its conversation slot and drops it when the window closes', () => {
		const withChats = reduceWorkspaceLayout(canonicalWorkspaceSnapshot(), [
			{ type: 'set-window-chat', windowId: 'window-main', chatId: 'chat-a' },
			{ type: 'set-window-chat', windowId: 'window-files', chatId: 'chat-b' },
		]);
		const withRun = reduceWorkspaceLayout(withChats, [
			{
				type: 'register-surface',
				surface: workflowRunSurface('run-1'),
				windowId: 'window-main',
			},
		]);

		expect(withRun.surfaces[chatViewSurfaceId('window-main')]).toBeUndefined();
		expect(retainedChatSurfaceIds(withRun).has(chatViewSurfaceId('window-main'))).toBe(true);

		const afterClose = reduceWorkspaceLayout(withRun, [
			{ type: 'close-window', windowId: 'window-main' },
		]);

		expect(retainedChatSurfaceIds(afterClose).has(chatViewSurfaceId('window-main'))).toBe(false);
		expect(retainedChatSurfaceIds(afterClose).has(chatViewSurfaceId('window-files'))).toBe(true);
	});

	it('bounds retained chat surface ids by the surviving window ceiling', () => {
		const initial = reduceWorkspaceLayout(canonicalWorkspaceSnapshot(), [
			{ type: 'set-window-chat', windowId: 'window-main', chatId: 'chat-a' },
		]);
		const ids = retainedChatSurfaceIds(initial);

		expect(ids.size).toBeLessThanOrEqual(WORKSPACE_WINDOW_RESOURCE_CEILING);
		expect(ids.size).toBe(collectWindowNodes(initial.desktopRoot).length);
	});
});
