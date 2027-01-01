import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { SvelteMap } from 'svelte/reactivity';
import type {
	TerminalAttachmentState,
	TerminalClientSession,
} from '$lib/terminal/sessions/terminal-registry.svelte.js';
import * as m from '$lib/paraglide/messages.js';
import TerminalWindowMenuItemsTestHost from './TerminalWindowMenuItemsTestHost.svelte';

const fakes = vi.hoisted(() => ({
	sessions: new Map<string, TerminalClientSession>(),
	fontSize: 'default',
	clipboardMessage: '',
	closeBlocked: false,
	pasteFromClipboard: vi.fn<() => Promise<boolean>>(),
	ensureRuntime: vi.fn(),
	reattach: vi.fn(),
	terminateTerminalSession: vi.fn<(terminalId: string) => Promise<boolean>>(),
	isSurfaceCloseBlocked: vi.fn<(surfaceId: string) => boolean>(),
	setLocalSetting: vi.fn(),
	notifyError: vi.fn(),
}));

vi.mock('$lib/context', () => ({
	getTerminalRegistry: () => ({
		executorIdFor: () => 'local',
		executorLabel: () => 'Local',
		get sessions() {
			return Object.fromEntries(fakes.sessions);
		},
		ensureRuntime: fakes.ensureRuntime,
		reattach: fakes.reattach,
	}),
	getWorkspaceCoordinator: () => ({
		terminateTerminalSession: fakes.terminateTerminalSession,
		isSurfaceCloseBlocked: fakes.isSurfaceCloseBlocked,
	}),
	getLocalSettings: () => ({
		get terminalFontSize() {
			return fakes.fontSize;
		},
		set: fakes.setLocalSetting,
	}),
	getNotifications: () => ({ error: fakes.notifyError }),
	getOptionalTransientLayers: () => null,
}));

function terminalSession(attachmentState: TerminalAttachmentState): TerminalClientSession {
	return {
		metadata: {
			terminalId: 'terminal-1',
			displaySequence: 1,
			title: null,
			initialWorkingDirectory: '/workspace/project',
			processStatus: 'running',
			attachmentStatus: 'attached',
			createdAt: '2026-08-31T00:00:00.000Z',
			exitCode: null,
			latestOutputSequence: 0,
		},
		attachmentState,
		runtimeState: 'ready',
		runtimeError: null,
		runtimeErrorRequiresPageReload: false,
		lastReceivedSequence: 0,
		replayTruncatedAt: null,
	};
}

async function openMenu(): Promise<void> {
	await fireEvent.click(screen.getByRole('button', { name: m.workspace_window_actions() }));
}

function setSessions(...sessions: TerminalClientSession[]): void {
	fakes.sessions.clear();
	for (const session of sessions) fakes.sessions.set(session.metadata.terminalId, session);
}

describe('TerminalWindowMenuItems', () => {
	beforeEach(() => {
		vi.clearAllMocks();
		fakes.sessions = new SvelteMap();
		setSessions(terminalSession('attached'));
		fakes.fontSize = 'default';
		fakes.clipboardMessage = '';
		fakes.closeBlocked = false;
		fakes.pasteFromClipboard.mockResolvedValue(true);
		fakes.ensureRuntime.mockImplementation(async () => ({
			pasteFromClipboard: fakes.pasteFromClipboard,
			get clipboardMessage() {
				return fakes.clipboardMessage;
			},
		}));
		fakes.terminateTerminalSession.mockResolvedValue(true);
		fakes.isSurfaceCloseBlocked.mockImplementation(() => fakes.closeBlocked);
	});

	afterEach(cleanup);

	it('offers active terminal actions without duplicating terminal creation', async () => {
		const onRename = vi.fn();
		render(TerminalWindowMenuItemsTestHost, { terminalId: 'terminal-1', onRename });
		await openMenu();

		expect(screen.getByRole('menuitem', { name: m.terminal_rename() })).toBeTruthy();
		expect(screen.getByRole('menuitem', { name: m.terminal_paste() })).toBeTruthy();
		expect(screen.getByRole('menuitem', { name: /Font size 13px/ })).toBeTruthy();
		expect(screen.getByRole('menuitem', { name: m.terminal_terminate() })).toBeTruthy();
		expect(screen.queryByRole('menuitem', { name: m.terminal_reattach() })).toBeNull();
		expect(screen.queryByRole('menuitem', { name: m.workspace_new_terminal() })).toBeNull();
		await fireEvent.click(screen.getByRole('menuitem', { name: m.terminal_rename() }));
		expect(onRename).toHaveBeenCalledOnce();

		await openMenu();
		await fireEvent.click(screen.getByRole('menuitem', { name: m.terminal_paste() }));
		await waitFor(() => expect(fakes.ensureRuntime).toHaveBeenCalledWith('terminal-1'));
		expect(fakes.pasteFromClipboard).toHaveBeenCalledOnce();
	});

	it.each([
		['connecting', true],
		['attached', false],
		['detached', true],
		['taken-over', true],
		['unavailable', true],
	] as const)('sets paste availability while %s', async (attachmentState, disabled) => {
		setSessions(terminalSession(attachmentState));
		render(TerminalWindowMenuItemsTestHost, { terminalId: 'terminal-1' });
		await openMenu();

		const paste = screen.getByRole('menuitem', { name: m.terminal_paste() });
		expect(paste.getAttribute('aria-disabled')).toBe(disabled ? 'true' : 'false');
		if (disabled) {
			await fireEvent.click(paste);
			expect(fakes.ensureRuntime).not.toHaveBeenCalled();
			expect(fakes.pasteFromClipboard).not.toHaveBeenCalled();
		}
	});

	it('disables paste when an attached terminal becomes detached', async () => {
		render(TerminalWindowMenuItemsTestHost, { terminalId: 'terminal-1' });
		await openMenu();
		const paste = () => screen.getByRole('menuitem', { name: m.terminal_paste() });
		expect(paste().getAttribute('aria-disabled')).toBe('false');

		setSessions(terminalSession('detached'));
		await waitFor(() => expect(paste().getAttribute('aria-disabled')).toBe('true'));
		await fireEvent.click(paste());
		expect(fakes.ensureRuntime).not.toHaveBeenCalled();
		expect(fakes.pasteFromClipboard).not.toHaveBeenCalled();
	});

	it('reattaches a detached terminal', async () => {
		setSessions(terminalSession('detached'));
		render(TerminalWindowMenuItemsTestHost, { terminalId: 'terminal-1' });
		await openMenu();

		await fireEvent.click(screen.getByRole('menuitem', { name: m.terminal_reattach() }));

		expect(fakes.reattach).toHaveBeenCalledWith('terminal-1');
	});

	it('persists font size from the terminal submenu', async () => {
		render(TerminalWindowMenuItemsTestHost, { terminalId: 'terminal-1' });
		await openMenu();

		const fontSize = screen.getByRole('menuitem', { name: /Font size 13px/ });
		fontSize.focus();
		await fireEvent.keyDown(fontSize, { key: 'ArrowRight' });
		await fireEvent.click(await screen.findByRole('menuitemradio', { name: '18px' }));

		expect(fakes.setLocalSetting).toHaveBeenCalledWith('terminalFontSize', '18');
	});

	it('terminates explicitly and reports clipboard feedback', async () => {
		fakes.clipboardMessage = m.shell_errors_clipboard_empty();
		fakes.pasteFromClipboard.mockResolvedValue(false);
		render(TerminalWindowMenuItemsTestHost, { terminalId: 'terminal-1' });
		await openMenu();
		await fireEvent.click(screen.getByRole('menuitem', { name: m.terminal_paste() }));

		await waitFor(() =>
			expect(fakes.notifyError).toHaveBeenCalledWith(m.shell_errors_clipboard_empty()),
		);
		await openMenu();
		await fireEvent.click(screen.getByRole('menuitem', { name: m.terminal_terminate() }));

		expect(fakes.terminateTerminalSession).toHaveBeenCalledWith('terminal-1');
	});
});
