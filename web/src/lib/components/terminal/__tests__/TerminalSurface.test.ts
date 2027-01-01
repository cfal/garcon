import { cleanup, createEvent, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import TerminalSurfaceTestHost from './TerminalSurfaceTestHost.svelte';
import { ApiError } from '$lib/api/client';
import { LOCAL_STORAGE_KEYS } from '$lib/utils/local-persistence';
import { bindIosContextMenuSuppression } from '$lib/components/layout/suppress-ios-context-menu.js';

describe('TerminalSurface', () => {
	beforeEach(() => {
		localStorage.clear();
	});
	afterEach(async () => {
		cleanup();
		await new Promise((resolve) => window.setTimeout(resolve, 30));
	});

	it('labels the terminal path as its initial directory rather than its current directory', () => {
		render(TerminalSurfaceTestHost, { host: 'mobile' });

		expect(screen.getByText('Started in Local: /workspace/project')).toBeTruthy();
	});

	it('labels placed sessions with their workspace window number', () => {
		render(TerminalSurfaceTestHost, { host: 'mobile' });

		expect(screen.getByRole('option', { name: 'Local 1 - running - Window 1' })).toBeTruthy();
		expect(screen.getByRole('option', { name: 'Local: Build logs - running' })).toBeTruthy();
	});

	it.each(['detached', 'taken-over'] as const)(
		'exposes %s status outside hover-only context',
		(attachmentState) => {
			render(TerminalSurfaceTestHost, { host: 'mobile', attachmentState });
			const status = screen.getByRole('status', {
				name: attachmentState === 'detached' ? 'Detached' : 'Taken over',
			});
			expect(status.classList.contains('terminal-context')).toBe(false);
		},
	);

	it('shows and retries only the missing terminal host inventory', async () => {
		const onList = vi.fn();
		render(TerminalSurfaceTestHost, {
			host: 'mobile',
			terminalId: 'missing',
			executorError: 'Local inventory failed',
			onList,
		});
		expect(screen.getByText('Local inventory failed')).toBeTruthy();
		expect(screen.queryByText('Another host failed')).toBeNull();
		await fireEvent.click(screen.getByRole('button', { name: 'Retry' }));
		expect(onList).toHaveBeenCalledWith('local');
	});

	it('keeps attachment status in the mobile session picker title', async () => {
		const view = render(TerminalSurfaceTestHost, { host: 'mobile' });
		const picker = screen.getByRole('combobox', { name: 'Terminal session' });
		expect(picker.getAttribute('title')).toBe('Local 1 - Local: /workspace/project - Attached');
		await view.rerender({ attachmentState: 'taken-over' });
		expect(picker.getAttribute('title')).toBe('Local 1 - Local: /workspace/project - Taken over');
	});

	it('updates the mobile picker title for custom titles and missing sessions', async () => {
		const view = render(TerminalSurfaceTestHost, { host: 'mobile' });
		const picker = screen.getByRole('combobox', { name: 'Terminal session' });
		await view.rerender({ terminalId: 'terminal-2' });
		expect(picker.getAttribute('title')).toBe('Build logs - Local: /workspace/project - Attached');
		await view.rerender({ terminalId: 'missing' });
		expect(picker.hasAttribute('title')).toBe(false);
	});

	it.each(['connecting', 'detached', 'taken-over', 'unavailable'] as const)(
		'disables paste while %s',
		async (attachmentState) => {
			const onPaste = vi.fn();
			render(TerminalSurfaceTestHost, { host: 'mobile', attachmentState, onPaste });
			await screen.findByRole('button', { name: 'Ctrl' });
			const paste = screen.getByRole('button', {
				name: 'Paste into terminal',
			}) as HTMLButtonElement;

			expect(paste.disabled).toBe(true);
			await fireEvent.click(paste);
			expect(onPaste).not.toHaveBeenCalled();
		},
	);

	it('calls the runtime once when the enabled toolbar paste is clicked and disables it when detached', async () => {
		const onPaste = vi.fn();
		const view = render(TerminalSurfaceTestHost, { host: 'mobile', onPaste });
		await screen.findByRole('button', { name: 'Ctrl' });
		const paste = () =>
			screen.getByRole('button', { name: 'Paste into terminal' }) as HTMLButtonElement;

		expect(paste().disabled).toBe(false);
		await fireEvent.click(paste());
		expect(onPaste).toHaveBeenCalledOnce();
		await view.rerender({ host: 'mobile', attachmentState: 'detached', onPaste });
		expect(paste().disabled).toBe(true);
		await fireEvent.click(paste());
		expect(onPaste).toHaveBeenCalledOnce();
	});

	it('shows input helpers on a coarse-pointer desktop', async () => {
		const originalMatchMedia = window.matchMedia;
		Object.defineProperty(window, 'matchMedia', {
			configurable: true,
			value: vi.fn(() => ({
				matches: true,
				media: '(pointer: coarse)',
				onchange: null,
				addEventListener: vi.fn(),
				removeEventListener: vi.fn(),
				addListener: vi.fn(),
				removeListener: vi.fn(),
				dispatchEvent: vi.fn(),
			})),
		});
		try {
			render(TerminalSurfaceTestHost, { host: 'window-main' });
			expect(await screen.findByRole('button', { name: 'Ctrl' })).toBeTruthy();
		} finally {
			Object.defineProperty(window, 'matchMedia', {
				configurable: true,
				value: originalMatchMedia,
			});
		}
	});

	it('omits the session toolbar from desktop window presentation', () => {
		render(TerminalSurfaceTestHost, { host: 'window-main' });

		expect(screen.queryByRole('combobox', { name: 'Terminal session' })).toBeNull();
		expect(screen.queryByRole('button', { name: 'New terminal' })).toBeNull();
		expect(screen.queryByRole('button', { name: 'Terminate' })).toBeNull();
		expect(screen.queryByRole('button', { name: 'Terminal settings' })).toBeNull();
	});

	it('shows input helpers and guarded tab Close only in mobile presentation', async () => {
		const onClose = vi.fn();
		const onModifier = vi.fn();
		const onToolbarKey = vi.fn();
		const { rerender } = render(TerminalSurfaceTestHost, {
			host: 'window-main',
			onClose,
			onModifier,
			onToolbarKey,
		});

		expect(screen.queryByRole('button', { name: 'Ctrl' })).toBeNull();
		expect(screen.queryByRole('button', { name: 'Close terminal tab' })).toBeNull();

		await rerender({ host: 'mobile', onClose, onModifier, onToolbarKey });
		await fireEvent.click(await screen.findByRole('button', { name: 'Ctrl' }));
		await fireEvent.click(screen.getByRole('button', { name: 'Esc' }));
		await fireEvent.click(screen.getByRole('button', { name: 'Exit terminal' }));

		expect(onModifier).toHaveBeenCalledWith('ctrl');
		expect(onToolbarKey).toHaveBeenCalledWith('escape');
		expect(onClose).toHaveBeenCalledWith('terminal:terminal-1');
	});

	it('keeps terminal focus and prevents pointer focus transfer for mobile modifiers', async () => {
		const onFocus = vi.fn();
		render(TerminalSurfaceTestHost, { host: 'mobile', onFocus });
		const focusTarget = screen.getByTestId('terminal-focus-target');
		focusTarget.focus();

		for (const name of ['Ctrl', 'Alt']) {
			const modifier = await screen.findByRole('button', { name });
			expect(modifier.hasAttribute('data-owns-pointer-focus')).toBe(true);
			const pointerDown = createEvent.pointerDown(modifier, {
				bubbles: true,
				cancelable: true,
				pointerType: 'touch',
			});

			fireEvent(modifier, pointerDown);

			expect(pointerDown.defaultPrevented).toBe(true);
			expect(document.activeElement).toBe(focusTarget);
			await fireEvent.click(modifier);
		}

		expect(onFocus).toHaveBeenCalledTimes(2);
	});

	it('keeps terminal input focus during modifier right-click with context menu suppression bound', async () => {
		render(TerminalSurfaceTestHost, { host: 'mobile' });
		const focusTarget = screen.getByTestId('terminal-focus-target');
		focusTarget.focus();
		expect(document.activeElement).toBe(focusTarget);
		const cleanup = bindIosContextMenuSuppression(true)!;

		try {
			for (const name of ['Ctrl', 'Alt']) {
				const modifier = await screen.findByRole('button', { name });
				expect(modifier.hasAttribute('data-owns-pointer-focus')).toBe(true);

				await fireEvent.pointerDown(modifier, { button: 2, bubbles: true, cancelable: true });
				expect(document.activeElement).toBe(focusTarget);

				expect(
					modifier.dispatchEvent(
						new MouseEvent('contextmenu', {
							bubbles: true,
							cancelable: true,
							button: 2,
						}),
					),
				).toBe(false);
				expect(document.activeElement).toBe(focusTarget);
			}
		} finally {
			cleanup();
		}
	});

	it.each(['Ctrl', 'Alt'])(
		'shows pending and locked %s modifiers without moving focus',
		async (name) => {
			const now = vi.spyOn(Date, 'now').mockReturnValue(1000);
			try {
				render(TerminalSurfaceTestHost, { host: 'mobile' });
				const button = await screen.findByRole('button', { name });
				const lock = button.querySelector('svg')!;
				expect(button.getAttribute('aria-pressed')).toBe('false');
				expect(button.classList).not.toContain('bg-interactive-accent');
				expect(lock.classList).toContain('invisible');

				await fireEvent.click(button);
				const description = document.getElementById(button.getAttribute('aria-describedby')!);
				expect(description?.textContent).toBe('Next key');
				expect(button.getAttribute('aria-pressed')).toBe('true');
				expect(button.classList).toContain('bg-interactive-accent');
				expect(lock.classList).toContain('invisible');
				await fireEvent.click(screen.getByRole('button', { name: 'Esc' }));
				expect(button.getAttribute('aria-pressed')).toBe('false');

				await fireEvent.click(button);
				await fireEvent.click(button);
				expect(description?.textContent).toBe('Locked');
				expect(lock.classList).not.toContain('invisible');
				await fireEvent.click(screen.getByRole('button', { name: 'Esc' }));
				expect(button.getAttribute('aria-pressed')).toBe('true');
				await fireEvent.click(button);
				expect(button.getAttribute('aria-pressed')).toBe('false');
				expect(lock.classList).toContain('invisible');
			} finally {
				now.mockRestore();
			}
		},
	);

	it('shows a discoverable mobile exit control', async () => {
		render(TerminalSurfaceTestHost, { host: 'mobile' });

		expect(await screen.findByRole('button', { name: 'Exit terminal' })).toBeTruthy();
	});

	it('shows an exited-terminal cleanup failure from mobile Close', async () => {
		render(TerminalSurfaceTestHost, {
			host: 'mobile',
			closeError: new Error('Terminal cleanup failed'),
		});

		await fireEvent.click(screen.getByRole('button', { name: 'Exit terminal' }));

		expect(await screen.findByText('Terminal cleanup failed')).toBeTruthy();
	});

	it('adds the mobile renderer inset only in mobile presentation', async () => {
		const { container, rerender } = render(TerminalSurfaceTestHost, { host: 'window-main' });
		const terminalHost = container.querySelector<HTMLElement>('[data-terminal-host]');

		expect(terminalHost?.classList.contains('mobile-terminal-host')).toBe(false);
		expect(terminalHost?.classList.contains('bg-background')).toBe(true);
		expect(terminalHost?.classList.contains('bg-terminal-bg')).toBe(false);

		await rerender({ host: 'mobile' });

		expect(terminalHost?.classList.contains('mobile-terminal-host')).toBe(true);
		expect(terminalHost?.classList.contains('bg-background')).toBe(false);
		expect(terminalHost?.classList.contains('bg-terminal-bg')).toBe(true);
	});

	it('terminates the session only from the explicit mobile toolbar action', async () => {
		const onTerminate = vi.fn();
		render(TerminalSurfaceTestHost, { host: 'mobile', onTerminate });

		await fireEvent.click(screen.getByRole('button', { name: 'Terminate' }));

		expect(onTerminate).toHaveBeenCalledWith('terminal-1');
	});

	it('renames the session from the mobile toolbar action', async () => {
		const onRename = vi.fn();
		render(TerminalSurfaceTestHost, { host: 'mobile', onRename });

		await fireEvent.click(screen.getByRole('button', { name: 'Rename' }));
		const input = screen.getByRole('textbox', { name: 'Terminal name' });
		await fireEvent.input(input, { target: { value: 'Dev server' } });
		await fireEvent.click(screen.getByRole('button', { name: 'Save' }));

		expect(onRename).toHaveBeenCalledWith('terminal-1', 'Dev server');
	});

	it('focuses the session picker when the server reports the terminal cap', async () => {
		render(TerminalSurfaceTestHost, {
			host: 'mobile',
			createError: new ApiError(409, 'Limit reached', 'terminal-limit'),
		});

		await fireEvent.click(screen.getByRole('button', { name: 'New Terminal' }));
		await Promise.resolve();
		expect(document.activeElement).toBe(screen.getByRole('combobox', { name: 'Terminal session' }));
	});

	it('switches the current terminal tab instead of opening another tab', async () => {
		const onSwitch = vi.fn();
		render(TerminalSurfaceTestHost, { host: 'mobile', onSwitch });

		await fireEvent.change(screen.getByRole('combobox', { name: 'Terminal session' }), {
			target: { value: 'terminal-2' },
		});

		expect(onSwitch).toHaveBeenCalledWith('terminal-1', 'terminal-2');
	});

	it('creates a terminal by replacing the current terminal tab', async () => {
		const onCreateReplacing = vi.fn();
		render(TerminalSurfaceTestHost, { host: 'mobile', onCreateReplacing });

		await fireEvent.click(screen.getByRole('button', { name: 'New Terminal' }));

		expect(onCreateReplacing).toHaveBeenCalledWith('terminal-1');
	});

	it('delegates primary focus to the terminal runtime', async () => {
		const onFocus = vi.fn();
		const onFontSize = vi.fn();
		const { rerender } = render(TerminalSurfaceTestHost, {
			host: 'window-main',
			onFocus,
			onFontSize,
			focusRequestToken: 0,
		});
		await waitFor(() => expect(onFontSize).toHaveBeenCalled());

		await rerender({ host: 'window-main', onFocus, onFontSize, focusRequestToken: 1 });

		await waitFor(() => expect(onFocus).toHaveBeenCalledOnce());
	});

	it('ignores runtime completion after the surface unmounts', async () => {
		let releaseRuntime!: () => void;
		const runtimeDelay = new Promise<void>((resolve) => {
			releaseRuntime = resolve;
		});
		const onFontSize = vi.fn();
		const view = render(TerminalSurfaceTestHost, {
			host: 'window-main',
			runtimeDelay,
			onFontSize,
		});

		view.unmount();
		releaseRuntime();
		await Promise.resolve();
		await Promise.resolve();

		expect(onFontSize).not.toHaveBeenCalled();
	});

	it('ignores runtime completion after switching terminal sessions', async () => {
		let releaseFirstRuntime!: () => void;
		const firstRuntimeDelay = new Promise<void>((resolve) => {
			releaseFirstRuntime = resolve;
		});
		const onFontSize = vi.fn();
		const runtimeDelays = {
			'terminal-1': firstRuntimeDelay,
			'terminal-2': Promise.resolve(),
		};
		const { rerender } = render(TerminalSurfaceTestHost, {
			host: 'window-main',
			terminalId: 'terminal-1',
			runtimeDelays,
			onFontSize,
		});

		await rerender({
			host: 'window-main',
			terminalId: 'terminal-2',
			runtimeDelays,
			onFontSize,
		});
		await waitFor(() => expect(onFontSize).toHaveBeenCalledOnce());
		releaseFirstRuntime();
		await Promise.resolve();
		await Promise.resolve();

		expect(onFontSize).toHaveBeenCalledOnce();
	});

	it('shows a retry action for runtime loading failures', async () => {
		const onReattach = vi.fn();
		render(TerminalSurfaceTestHost, {
			host: 'window-main',
			runtimeError: 'Terminal chunk unavailable',
			onReattach,
		});

		expect(screen.getByText('Terminal chunk unavailable')).toBeTruthy();
		await fireEvent.click(screen.getByRole('button', { name: 'Retry' }));

		expect(onReattach).toHaveBeenCalledWith('terminal-1');
	});

	it('applies cross-tab font changes without reattaching the renderer', async () => {
		const onFontPreference = vi.fn();
		const onAttach = vi.fn();
		render(TerminalSurfaceTestHost, { host: 'mobile', onFontPreference, onAttach });
		await waitFor(() => expect(onFontPreference).toHaveBeenLastCalledWith('default'));
		const attachments = onAttach.mock.calls.length;
		localStorage.setItem(
			LOCAL_STORAGE_KEYS.localSettings,
			JSON.stringify({ terminalFont: 'departure-mono' }),
		);
		window.dispatchEvent(
			new StorageEvent('storage', {
				key: LOCAL_STORAGE_KEYS.localSettings,
				storageArea: localStorage,
				newValue: JSON.stringify({ terminalFont: 'departure-mono' }),
			}),
		);
		await waitFor(() => expect(onFontPreference).toHaveBeenLastCalledWith('departure-mono'));
		expect(onAttach).toHaveBeenCalledTimes(attachments);
	});

	it('changes and persists the terminal font size from the toolbar settings', async () => {
		const onFontSize = vi.fn();
		render(TerminalSurfaceTestHost, { host: 'mobile', onFontSize });

		await waitFor(() => expect(onFontSize).toHaveBeenLastCalledWith(13));
		await fireEvent.click(screen.getByRole('button', { name: 'Terminal settings' }));
		const popover = document.querySelector('[data-slot="popover-content"]')!;
		expect(popover.classList).toContain('bg-popover');
		expect(popover.firstElementChild?.classList).not.toContain('border');
		expect(popover.firstElementChild?.classList).not.toContain('bg-card');
		await fireEvent.pointerDown(screen.getByRole('combobox', { name: 'Font size' }), {
			button: 0,
			ctrlKey: false,
			pointerType: 'mouse',
		});
		await fireEvent.pointerUp(await screen.findByRole('option', { name: '18px' }), {
			pointerType: 'mouse',
		});

		await waitFor(() => expect(onFontSize).toHaveBeenLastCalledWith(18));
		expect(
			JSON.parse(localStorage.getItem(LOCAL_STORAGE_KEYS.localSettings) ?? '{}'),
		).toMatchObject({ terminalFontSize: '18' });
	});
});
