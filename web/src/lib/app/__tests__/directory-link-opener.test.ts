import { afterEach, describe, expect, it, vi } from 'vitest';
import type { CanonicalFileIdentity } from '$shared/file-contracts';
import { createAppShellStore } from '$lib/stores/app-shell.svelte.js';
import { createNotificationsStore } from '$lib/stores/notifications.svelte.js';
import { ExecutorsStore } from '$lib/executors/executors-store.svelte.js';
import { localExecutor, remoteExecutor } from '$lib/executors/__tests__/fixtures';
import { CANONICAL_FILES_WINDOW_ID } from '$lib/workspace/canonical-layout.js';
import {
	createWorkspaceLayoutStore,
	reduceWorkspaceLayout,
	type WorkspaceLayoutStore,
} from '$lib/workspace/workspace-layout.svelte.js';
import { DirectoryLinkOpener } from '../directory-link-opener.js';

const REMOTE = remoteExecutor.id;
const remoteFilesExecutor = {
	...remoteExecutor,
	executorServices: { ...remoteExecutor.executorServices, files: true },
};
const EXECUTOR_UNAVAILABLE = 'Files are unavailable on this executor.';
const BEHIND_DIALOG = 'Opened Files in another view. Close this dialog to see it.';

function directory(executorId: string, normalizedRelativePath = 'actual') {
	return {
		type: 'directory' as const,
		executorId,
		canonicalFileRootPath: '/workspace',
		normalizedRelativePath,
	};
}

function withDialog(layout: WorkspaceLayoutStore, sessionId: string): string {
	const surfaceId = `file:${sessionId}`;
	layout.publish(
		layout.revision,
		reduceWorkspaceLayout(layout.snapshot, [
			{
				type: 'register-surface',
				surface: { id: surfaceId, type: 'file', fileSessionId: sessionId },
				windowId: CANONICAL_FILES_WINDOW_ID,
			},
			{ type: 'place-in-dialog', surfaceId },
		]),
	);
	return surfaceId;
}

function closeDialog(layout: WorkspaceLayoutStore, surfaceId: string): void {
	layout.publish(
		layout.revision,
		reduceWorkspaceLayout(layout.snapshot, [{ type: 'remove-surface', surfaceId }]),
	);
}

function harness(executors = [localExecutor, remoteFilesExecutor]) {
	const executorsStore = new ExecutorsStore();
	executorsStore.applySnapshot(executors);
	const layout = createWorkspaceLayoutStore();
	const appShell = createAppShellStore();
	const notifications = createNotificationsStore();
	const openFiles = vi.fn<() => Promise<void>>(async () => undefined);
	const revealDirectory = vi.fn<(identity: CanonicalFileIdentity) => void>();
	const opener = new DirectoryLinkOpener({
		layout,
		executors: executorsStore,
		appShell,
		notifications,
		openFiles,
		revealDirectory,
	});
	return { executorsStore, layout, appShell, notifications, openFiles, revealDirectory, opener };
}

describe('DirectoryLinkOpener', () => {
	const openers: DirectoryLinkOpener[] = [];

	afterEach(() => {
		for (const opener of openers.splice(0)) opener.destroy();
	});

	function assemble(executors = [localExecutor, remoteFilesExecutor]) {
		const h = harness(executors);
		openers.push(h.opener);
		return h;
	}

	it('shows Files and then reveals the linked directory', async () => {
		const h = assemble();

		await h.opener.captureDirectoryOpen('local')(directory('local'));

		expect(h.openFiles).toHaveBeenCalledOnce();
		expect(h.revealDirectory).toHaveBeenCalledExactlyOnceWith(directory('local'));
		expect(h.notifications.items).toEqual([]);
	});

	it('waits for Files before revealing the directory', async () => {
		const h = assemble();
		const attached = Promise.withResolvers<void>();
		h.openFiles.mockReturnValue(attached.promise);

		const pending = h.opener.captureDirectoryOpen('local')(directory('local'));

		expect(h.revealDirectory).not.toHaveBeenCalled();
		attached.resolve();
		await pending;

		expect(h.revealDirectory).toHaveBeenCalledExactlyOnceWith(directory('local'));
	});

	it('announces the Files view that opened behind a file dialog', async () => {
		const h = assemble();
		withDialog(h.layout, 'report');

		await h.opener.captureDirectoryOpen('local')(directory('local'));

		expect(h.revealDirectory).toHaveBeenCalledOnce();
		expect(h.notifications.items).toMatchObject([
			{ tone: 'info', message: BEHIND_DIALOG, key: 'file-opened-behind-dialog' },
		]);
	});

	it('stays silent when the dialog was opened after the link was captured', async () => {
		const h = assemble();
		const attached = Promise.withResolvers<void>();
		h.openFiles.mockReturnValue(attached.promise);

		const pending = h.opener.captureDirectoryOpen('local')(directory('local'));
		withDialog(h.layout, 'report');
		attached.resolve();
		await pending;

		expect(h.revealDirectory).toHaveBeenCalledOnce();
		expect(h.notifications.items).toEqual([]);
	});

	it('stays silent when the dialog was replaced while Files opened', async () => {
		const h = assemble();
		withDialog(h.layout, 'first');
		const attached = Promise.withResolvers<void>();
		h.openFiles.mockReturnValue(attached.promise);

		const pending = h.opener.captureDirectoryOpen('local')(directory('local'));
		closeDialog(h.layout, 'file:first');
		withDialog(h.layout, 'second');
		attached.resolve();
		await pending;

		expect(h.revealDirectory).toHaveBeenCalledOnce();
		expect(h.notifications.items).toEqual([]);
	});

	it('stays silent on a phone', async () => {
		const h = assemble();
		withDialog(h.layout, 'report');
		h.appShell.isMobile = true;

		await h.opener.captureDirectoryOpen('local')(directory('local'));

		expect(h.revealDirectory).toHaveBeenCalledOnce();
		expect(h.notifications.items).toEqual([]);
	});

	it('ignores an older link once a newer one is captured', async () => {
		const h = assemble();
		const attached = Promise.withResolvers<void>();
		h.openFiles.mockReturnValueOnce(attached.promise);

		const older = h.opener.captureDirectoryOpen('local')(directory('local', 'older'));
		const newer = h.opener.captureDirectoryOpen('local')(directory('local', 'newer'));
		attached.resolve();
		await Promise.all([older, newer]);

		expect(h.openFiles).toHaveBeenCalledTimes(2);
		expect(h.revealDirectory).toHaveBeenCalledExactlyOnceWith(directory('local', 'newer'));
	});

	it('does nothing once disposed while Files is opening', async () => {
		const h = assemble();
		withDialog(h.layout, 'report');
		const attached = Promise.withResolvers<void>();
		h.openFiles.mockReturnValue(attached.promise);

		const pending = h.opener.captureDirectoryOpen('local')(directory('local'));
		h.opener.destroy();
		attached.resolve();
		await pending;

		expect(h.revealDirectory).not.toHaveBeenCalled();
		expect(h.notifications.items).toEqual([]);
	});

	it('does nothing for a link captured before disposal', async () => {
		const h = assemble();
		const open = h.opener.captureDirectoryOpen('local');
		h.opener.destroy();

		await open(directory('local'));

		expect(h.openFiles).not.toHaveBeenCalled();
		expect(h.revealDirectory).not.toHaveBeenCalled();
	});

	describe('executors', () => {
		it('refuses to open Files when the executor stopped serving files', async () => {
			const h = assemble();
			const open = h.opener.captureDirectoryOpen(REMOTE);
			h.executorsStore.applySnapshot([localExecutor, remoteExecutor]);

			await expect(open(directory(REMOTE))).rejects.toThrow(EXECUTOR_UNAVAILABLE);

			expect(h.openFiles).not.toHaveBeenCalled();
			expect(h.revealDirectory).not.toHaveBeenCalled();
		});

		it('refuses to reveal when Local was replaced while Files opened', async () => {
			const h = assemble();
			const attached = Promise.withResolvers<void>();
			h.openFiles.mockReturnValue(attached.promise);

			const pending = h.opener.captureDirectoryOpen('local')(directory('local'));
			h.executorsStore.applySnapshot([
				{ ...localExecutor, projectBasePath: '/other' },
				remoteFilesExecutor,
			]);
			attached.resolve();

			await expect(pending).rejects.toThrow(EXECUTOR_UNAVAILABLE);
			expect(h.revealDirectory).not.toHaveBeenCalled();
		});

		it('keeps a Local link when a remote executor is replaced', async () => {
			const h = assemble();
			const attached = Promise.withResolvers<void>();
			h.openFiles.mockReturnValue(attached.promise);

			const pending = h.opener.captureDirectoryOpen('local')(directory('local'));
			h.executorsStore.applySnapshot([
				localExecutor,
				{ ...remoteFilesExecutor, instanceId: 'replacement-instance' },
			]);
			attached.resolve();
			await pending;

			expect(h.revealDirectory).toHaveBeenCalledExactlyOnceWith(directory('local'));
		});

		it('keeps a remote link when Local is replaced', async () => {
			const h = assemble();
			const attached = Promise.withResolvers<void>();
			h.openFiles.mockReturnValue(attached.promise);

			const pending = h.opener.captureDirectoryOpen(REMOTE)(directory(REMOTE));
			h.executorsStore.applySnapshot([
				{ ...localExecutor, projectBasePath: '/other' },
				remoteFilesExecutor,
			]);
			attached.resolve();
			await pending;

			expect(h.revealDirectory).toHaveBeenCalledExactlyOnceWith(directory(REMOTE));
		});

		it('refuses a remote link that lost its executor while Files opened', async () => {
			const h = assemble();
			const attached = Promise.withResolvers<void>();
			h.openFiles.mockReturnValue(attached.promise);

			const pending = h.opener.captureDirectoryOpen(REMOTE)(directory(REMOTE));
			h.executorsStore.applySnapshot([
				localExecutor,
				{ ...remoteFilesExecutor, instanceId: 'replacement-instance' },
			]);
			attached.resolve();

			await expect(pending).rejects.toThrow(EXECUTOR_UNAVAILABLE);
			expect(h.revealDirectory).not.toHaveBeenCalled();
		});
	});
});
