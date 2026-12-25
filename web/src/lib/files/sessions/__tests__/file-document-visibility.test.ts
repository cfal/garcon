import { describe, expect, it, vi } from 'vitest';
import { remoteExecutor } from '$lib/executors/__tests__/fixtures';
import {
	CANONICAL_FILES_WINDOW_ID,
	canonicalWorkspaceSnapshot,
} from '$lib/workspace/canonical-layout.js';
import {
	fileSurfaceId,
	type WorkspaceLayoutMutation,
	type WorkspaceLayoutSnapshot,
} from '$lib/workspace/surface-types.js';
import { reduceWorkspaceLayout } from '$lib/workspace/workspace-layout.svelte.js';
import type { FileSessionRegistry } from '../file-session-registry.svelte.js';
import { FileViewSession } from '../file-view-session.svelte.js';
import { FileDocumentVisibility } from '../file-document-visibility.js';
import { FileSession } from './file-session-fixture.js';

type FileView = ReturnType<typeof view>;

function view(executorId: string, normalizedRelativePath: string) {
	return new FileSession(
		{ executorId, canonicalFileRootPath: '/workspace', normalizedRelativePath },
		`${executorId}:${normalizedRelativePath}`,
	);
}

function fileSurface(sessionId: string) {
	return { id: fileSurfaceId(sessionId), type: 'file' as const, fileSessionId: sessionId };
}

function registered(view: FileView, index: number): WorkspaceLayoutMutation {
	return {
		type: 'register-surface',
		surface: fileSurface(view.id),
		windowId: CANONICAL_FILES_WINDOW_ID,
		index,
	};
}

function desktopPresenting(active: FileView, ...parked: FileView[]): WorkspaceLayoutSnapshot {
	return reduceWorkspaceLayout(canonicalWorkspaceSnapshot(), [
		...[active, ...parked].map(registered),
		{
			type: 'activate-window-tab',
			windowId: CANONICAL_FILES_WINDOW_ID,
			surfaceId: fileSurfaceId(active.id),
		},
	]);
}

function mobilePresenting(active: FileView): WorkspaceLayoutSnapshot {
	return reduceWorkspaceLayout(canonicalWorkspaceSnapshot(), [
		registered(active, 0),
		{ type: 'set-mobile-presentation', activeId: fileSurfaceId(active.id), returnStack: [] },
	]);
}

function dialogPresenting(active: FileView): WorkspaceLayoutSnapshot {
	return reduceWorkspaceLayout(canonicalWorkspaceSnapshot(), [
		registered(active, 0),
		{ type: 'place-in-dialog', surfaceId: fileSurfaceId(active.id) },
	]);
}

function registry(...views: readonly FileView[]) {
	const sessions = new Map(views.map((view) => [view.id, view] as const));
	const open = { documents: views.length > 0 };
	const visibilityChanged = vi.fn<(documentId: string) => void>();
	const port = {
		get: (sessionId: string) => sessions.get(sessionId) ?? null,
		hasOpenDocuments: () => open.documents,
		documentVisibilityChanged: visibilityChanged,
	} satisfies Pick<FileSessionRegistry, 'get' | 'hasOpenDocuments' | 'documentVisibilityChanged'>;
	return { open, visibilityChanged, port };
}

describe('FileDocumentVisibility', () => {
	it('tracks the document behind the presented file view', () => {
		const shown = view('local', 'shown.md');
		const parked = view('local', 'parked.md');
		const files = registry(shown, parked);
		const visibility = new FileDocumentVisibility();

		visibility.synchronize(files.port, desktopPresenting(shown, parked), false);

		expect(files.visibilityChanged).toHaveBeenCalledExactlyOnceWith(shown.documentId);
		expect(visibility.isVisible(shown.documentId)).toBe(true);
		expect(visibility.isVisible(parked.documentId)).toBe(false);
	});

	it('notifies only the documents whose presentation changed', () => {
		const shown = view('local', 'shown.md');
		const parked = view('local', 'parked.md');
		const files = registry(shown, parked);
		const visibility = new FileDocumentVisibility();
		visibility.synchronize(files.port, desktopPresenting(shown, parked), false);

		visibility.synchronize(files.port, desktopPresenting(shown, parked), false);

		expect(files.visibilityChanged).toHaveBeenCalledOnce();
	});

	it('reports the hidden document before the newly shown one', () => {
		const first = view('local', 'first.md');
		const second = view('local', 'second.md');
		const files = registry(first, second);
		const visibility = new FileDocumentVisibility();
		visibility.synchronize(files.port, desktopPresenting(first, second), false);

		visibility.synchronize(files.port, desktopPresenting(second, first), false);

		expect(files.visibilityChanged.mock.calls).toEqual([
			[first.documentId],
			[first.documentId],
			[second.documentId],
		]);
		expect(visibility.isVisible(first.documentId)).toBe(false);
		expect(visibility.isVisible(second.documentId)).toBe(true);
	});

	it('keeps a document visible while another of its views is presented', () => {
		const document = view('local', 'shared.md');
		const sameDocument = new FileViewSession(document.document, 'second-view');
		const files = registry(document, sameDocument);
		const visibility = new FileDocumentVisibility();
		visibility.synchronize(files.port, desktopPresenting(document, sameDocument), false);

		visibility.synchronize(files.port, desktopPresenting(sameDocument, document), false);

		expect(files.visibilityChanged).toHaveBeenCalledOnce();
		expect(visibility.isVisible(document.documentId)).toBe(true);
	});

	it('clears the presented documents without notifying once no document is open', () => {
		const shown = view('local', 'shown.md');
		const files = registry(shown);
		const visibility = new FileDocumentVisibility();
		visibility.synchronize(files.port, desktopPresenting(shown), false);

		files.open.documents = false;
		visibility.synchronize(files.port, desktopPresenting(shown), false);

		expect(files.visibilityChanged).toHaveBeenCalledOnce();
		expect(visibility.isVisible(shown.documentId)).toBe(false);
	});

	it('ignores a file surface whose view is gone', () => {
		const missing = view('local', 'gone.md');
		const open = view('local', 'open.md');
		const files = registry(open);
		const visibility = new FileDocumentVisibility();

		visibility.synchronize(files.port, desktopPresenting(missing, open), false);

		expect(files.visibilityChanged).not.toHaveBeenCalled();
	});

	it('follows the mobile presentation instead of the desktop tabs', () => {
		const desktop = view('local', 'desktop.md');
		const phone = view('local', 'phone.md');
		const files = registry(desktop, phone);
		const visibility = new FileDocumentVisibility();
		visibility.synchronize(files.port, desktopPresenting(desktop, phone), false);

		visibility.synchronize(files.port, mobilePresenting(phone), true);

		expect(files.visibilityChanged.mock.calls).toEqual([
			[desktop.documentId],
			[desktop.documentId],
			[phone.documentId],
		]);

		visibility.synchronize(files.port, desktopPresenting(desktop, phone), false);

		expect(files.visibilityChanged.mock.calls.slice(3)).toEqual([
			[phone.documentId],
			[desktop.documentId],
		]);
	});

	it('counts the file dialog as presented on desktop', () => {
		const report = view('local', 'report.md');
		const files = registry(report);
		const visibility = new FileDocumentVisibility();

		visibility.synchronize(files.port, dialogPresenting(report), false);

		expect(files.visibilityChanged).toHaveBeenCalledExactlyOnceWith(report.documentId);
	});

	it('tracks the same path on Local and on a remote executor as separate documents', () => {
		const local = view('local', 'notes/todo.md');
		const remote = view(remoteExecutor.id, 'notes/todo.md');
		const files = registry(local, remote);
		const visibility = new FileDocumentVisibility();
		visibility.synchronize(files.port, desktopPresenting(local, remote), false);
		expect(files.visibilityChanged.mock.calls).toEqual([[local.documentId]]);

		visibility.synchronize(files.port, desktopPresenting(remote, local), false);

		expect(files.visibilityChanged.mock.calls.slice(1)).toEqual([
			[local.documentId],
			[remote.documentId],
		]);
		expect(visibility.isVisible(local.documentId)).toBe(false);
		expect(visibility.isVisible(remote.documentId)).toBe(true);
	});
});
