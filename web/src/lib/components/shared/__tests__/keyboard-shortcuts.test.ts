import { render, screen } from '@testing-library/svelte';
import { describe, expect, it, vi } from 'vitest';

import { CANONICAL_CHAT_SURFACE_ID as CHAT_SURFACE_ID } from '$lib/workspace/canonical-layout.js';
import { assignGlobalShortcut } from '$lib/workspace/global-shortcuts.js';
import KeyboardShortcutsHost from './KeyboardShortcutsHost.svelte';

function createMockAppShell() {
	return {
		openSidebarSearch: vi.fn(),
		requestNewChat: vi.fn(),
		requestRenameSelectedChat: vi.fn(),
		requestRenameRun: vi.fn(),
		requestDeleteSelectedChat: vi.fn(),
		openSettings: vi.fn(),
	};
}

function createMockNavigation() {
	return {
		requestNavigateChatAbove: vi.fn(),
		requestNavigateChatBelow: vi.fn(),
	};
}

function fullscreenKey(options: KeyboardEventInit = {}): KeyboardEvent {
	return new KeyboardEvent('keydown', {
		key: 'F',
		ctrlKey: true,
		shiftKey: true,
		bubbles: true,
		cancelable: true,
		...options,
	});
}

describe('KeyboardShortcuts', () => {
	it('blocks protected shortcuts and retained focus traps during authentication repair', async () => {
		const appShell = createMockAppShell();
		const { rerender } = render(KeyboardShortcutsHost, {
			appShell,
			navigation: createMockNavigation(),
			authSuspended: true,
		});
		const trap = vi.fn();
		document.addEventListener('focusin', trap);
		try {
			window.dispatchEvent(
				new KeyboardEvent('keydown', { key: 's', ctrlKey: true, bubbles: true }),
			);
			document.dispatchEvent(new FocusEvent('focusin', { bubbles: true }));
			expect(appShell.openSidebarSearch).not.toHaveBeenCalled();
			expect(trap).not.toHaveBeenCalled();
			await rerender({ authSuspended: false });
			window.dispatchEvent(
				new KeyboardEvent('keydown', { key: 's', ctrlKey: true, bubbles: true }),
			);
			expect(appShell.openSidebarSearch).toHaveBeenCalledOnce();
		} finally {
			document.removeEventListener('focusin', trap);
		}
	});
	it('opens sidebar search on Ctrl-S while the chat list owns focus', async () => {
		const appShell = createMockAppShell();
		const navigation = createMockNavigation();

		render(KeyboardShortcutsHost, {
			appShell,
			navigation,
			onToggleCommandMenu: vi.fn(),
		});

		window.dispatchEvent(new KeyboardEvent('keydown', { key: 's', ctrlKey: true }));

		expect(appShell.openSidebarSearch).toHaveBeenCalledTimes(1);
	});

	it('opens sidebar search on Ctrl-S while Chat owns focus', async () => {
		const appShell = createMockAppShell();
		const navigation = createMockNavigation();

		render(KeyboardShortcutsHost, {
			appShell,
			navigation,
			onToggleCommandMenu: vi.fn(),
			focusOwner: 'chat',
		});

		const input = document.createElement('input');
		document.body.appendChild(input);
		input.focus();

		try {
			input.dispatchEvent(new KeyboardEvent('keydown', { key: 's', ctrlKey: true, bubbles: true }));
			expect(appShell.openSidebarSearch).toHaveBeenCalledTimes(1);
		} finally {
			input.remove();
		}
	});

	it('requests delete on Ctrl-Shift-D', async () => {
		const appShell = createMockAppShell();
		const navigation = createMockNavigation();

		render(KeyboardShortcutsHost, {
			appShell,
			navigation,
			onToggleCommandMenu: vi.fn(),
		});

		window.dispatchEvent(new KeyboardEvent('keydown', { key: 'D', ctrlKey: true, shiftKey: true }));

		expect(appShell.requestDeleteSelectedChat).toHaveBeenCalledTimes(1);
	});

	it('consumes Ctrl-D without deleting while the chat list owns focus', () => {
		const appShell = createMockAppShell();
		const event = new KeyboardEvent('keydown', {
			key: 'd',
			ctrlKey: true,
			cancelable: true,
		});

		render(KeyboardShortcutsHost, {
			appShell,
			navigation: createMockNavigation(),
		});
		window.dispatchEvent(event);

		expect(event.defaultPrevented).toBe(true);
		expect(appShell.requestDeleteSelectedChat).not.toHaveBeenCalled();
	});

	it('scrolls the primary region by half a page from surface chrome', () => {
		const onPrimaryScroll = vi.fn();
		render(KeyboardShortcutsHost, {
			appShell: createMockAppShell(),
			navigation: createMockNavigation(),
			focusOwner: 'file',
			onPrimaryScroll,
		});
		const toolbar = screen.getByRole('button', { name: 'Surface toolbar' });
		toolbar.focus();

		const down = new KeyboardEvent('keydown', {
			key: 'd',
			ctrlKey: true,
			bubbles: true,
			cancelable: true,
		});
		toolbar.dispatchEvent(down);
		const up = new KeyboardEvent('keydown', {
			key: 'u',
			ctrlKey: true,
			bubbles: true,
			cancelable: true,
		});
		toolbar.dispatchEvent(up);

		expect(onPrimaryScroll).toHaveBeenNthCalledWith(1, 'later');
		expect(onPrimaryScroll).toHaveBeenNthCalledWith(2, 'earlier');
		expect(down.defaultPrevented).toBe(true);
		expect(up.defaultPrevented).toBe(true);
	});

	it('uses customized half-page bindings in every non-terminal surface', () => {
		const onPrimaryScroll = vi.fn();
		render(KeyboardShortcutsHost, {
			appShell: createMockAppShell(),
			navigation: createMockNavigation(),
			focusOwner: 'file',
			onPrimaryScroll,
			globalShortcuts: {
				'scroll-half-page-down': { key: 'j', alt: true },
			},
		});
		const region = screen.getByRole('button', { name: 'Primary scroll region' });

		region.dispatchEvent(
			new KeyboardEvent('keydown', {
				key: 'd',
				ctrlKey: true,
				bubbles: true,
				cancelable: true,
			}),
		);
		region.dispatchEvent(
			new KeyboardEvent('keydown', {
				key: 'j',
				altKey: true,
				bubbles: true,
				cancelable: true,
			}),
		);

		expect(onPrimaryScroll).toHaveBeenCalledOnce();
		expect(onPrimaryScroll).toHaveBeenCalledWith('later');
	});

	it('keeps scrolling the last interacted contextual region within a surface', () => {
		const onPrimaryScroll = vi.fn();
		const onContextualScroll = vi.fn();
		render(KeyboardShortcutsHost, {
			appShell: createMockAppShell(),
			navigation: createMockNavigation(),
			focusOwner: 'chat',
			onPrimaryScroll,
			onContextualScroll,
		});
		const contextual = screen.getByRole('button', { name: 'Contextual scroll region' });
		contextual.dispatchEvent(new PointerEvent('pointerdown', { bubbles: true }));

		window.dispatchEvent(
			new KeyboardEvent('keydown', {
				key: 'd',
				ctrlKey: true,
				bubbles: true,
				cancelable: true,
			}),
		);

		expect(onContextualScroll).toHaveBeenCalledWith('later');
		expect(onPrimaryScroll).not.toHaveBeenCalled();
	});

	it('keeps a contextual pointer choice through its enclosing frame focus fallback', async () => {
		const onPrimaryScroll = vi.fn();
		const onContextualScroll = vi.fn();
		const { container } = render(KeyboardShortcutsHost, {
			appShell: createMockAppShell(),
			navigation: createMockNavigation(),
			focusOwner: 'file',
			onPrimaryScroll,
			onContextualScroll,
		});
		const frame = container.querySelector<HTMLElement>('[data-workspace-surface-id]');
		expect(frame).toBeTruthy();

		screen
			.getByTestId('contextual-content')
			.dispatchEvent(new PointerEvent('pointerdown', { bubbles: true }));
		await Promise.resolve();
		frame?.dispatchEvent(new FocusEvent('focusin', { bubbles: true }));
		frame?.dispatchEvent(
			new KeyboardEvent('keydown', {
				key: 'd',
				ctrlKey: true,
				bubbles: true,
				cancelable: true,
			}),
		);

		expect(onContextualScroll).toHaveBeenCalledWith('later');
		expect(onPrimaryScroll).not.toHaveBeenCalled();
	});

	it('returns to the primary region after interaction leaves a contextual viewport', () => {
		const onPrimaryScroll = vi.fn();
		const onContextualScroll = vi.fn();
		render(KeyboardShortcutsHost, {
			appShell: createMockAppShell(),
			navigation: createMockNavigation(),
			focusOwner: 'chat',
			onPrimaryScroll,
			onContextualScroll,
		});
		const contextual = screen.getByRole('button', { name: 'Contextual scroll region' });
		const toolbar = screen.getByRole('button', { name: 'Surface toolbar' });
		contextual.dispatchEvent(new PointerEvent('pointerdown', { bubbles: true }));
		toolbar.dispatchEvent(new PointerEvent('pointerdown', { bubbles: true }));

		window.dispatchEvent(
			new KeyboardEvent('keydown', {
				key: 'd',
				ctrlKey: true,
				cancelable: true,
			}),
		);

		expect(onPrimaryScroll).toHaveBeenCalledWith('later');
		expect(onContextualScroll).not.toHaveBeenCalled();
	});

	it('reuses the wheel target lookup while rechecking visibility at shortcut dispatch', () => {
		const onPrimaryScroll = vi.fn();
		const onContextualScroll = vi.fn();
		render(KeyboardShortcutsHost, {
			appShell: createMockAppShell(),
			navigation: createMockNavigation(),
			focusOwner: 'chat',
			onPrimaryScroll,
			onContextualScroll,
		});
		const child = screen.getByTestId('contextual-content');
		const region = child.parentElement;
		if (!region) throw new Error('Expected contextual scroll region');
		const closest = vi.spyOn(child, 'closest');
		for (let i = 0; i < 10; i++) child.dispatchEvent(new WheelEvent('wheel', { bubbles: true }));
		expect(closest).toHaveBeenCalledTimes(1);
		region.setAttribute('aria-hidden', 'true');
		window.dispatchEvent(new KeyboardEvent('keydown', { key: 'd', ctrlKey: true, cancelable: true }));
		expect(onPrimaryScroll).toHaveBeenCalledExactlyOnceWith('later');
		expect(onContextualScroll).not.toHaveBeenCalled();
	});

	it('stops non-terminal view handlers after consuming a half-page shortcut', () => {
		const onPrimaryScroll = vi.fn();
		render(KeyboardShortcutsHost, {
			appShell: createMockAppShell(),
			navigation: createMockNavigation(),
			focusOwner: 'file',
			onPrimaryScroll,
		});
		const region = screen.getByRole('button', { name: 'Primary scroll region' });
		const localHandler = vi.fn();
		region.addEventListener('keydown', localHandler);

		region.dispatchEvent(
			new KeyboardEvent('keydown', {
				key: 'd',
				ctrlKey: true,
				bubbles: true,
				cancelable: true,
			}),
		);

		expect(onPrimaryScroll).toHaveBeenCalledWith('later');
		expect(localHandler).not.toHaveBeenCalled();
	});

	it('uses half-page scrolling from editable targets outside the terminal', () => {
		const onPrimaryScroll = vi.fn();
		render(KeyboardShortcutsHost, {
			appShell: createMockAppShell(),
			navigation: createMockNavigation(),
			focusOwner: 'file',
			onPrimaryScroll,
		});
		const editor = screen.getByRole('textbox', { name: 'File editor input' });
		const localHandler = vi.fn();
		editor.addEventListener('keydown', localHandler);
		const event = new KeyboardEvent('keydown', {
			key: 'd',
			ctrlKey: true,
			bubbles: true,
			cancelable: true,
		});

		editor.dispatchEvent(event);

		expect(event.defaultPrevented).toBe(true);
		expect(onPrimaryScroll).toHaveBeenCalledWith('later');
		expect(localHandler).not.toHaveBeenCalled();
	});

	it('scrolls only the top file dialog region while the workspace is inert', () => {
		const onPrimaryScroll = vi.fn();
		const onTransientScroll = vi.fn();
		render(KeyboardShortcutsHost, {
			appShell: createMockAppShell(),
			navigation: createMockNavigation(),
			focusOwner: 'file',
			transientKind: 'file-dialog',
			transientSurface: true,
			onPrimaryScroll,
			onTransientScroll,
		});
		const dialogShortcut = new KeyboardEvent('keydown', {
			key: 'd',
			ctrlKey: true,
			bubbles: true,
			cancelable: true,
		});

		screen.getByRole('button', { name: 'Transient toolbar' }).dispatchEvent(dialogShortcut);

		expect(dialogShortcut.defaultPrevented).toBe(true);
		expect(onTransientScroll).toHaveBeenCalledWith('later');
		expect(onPrimaryScroll).not.toHaveBeenCalled();

		const backgroundShortcut = new KeyboardEvent('keydown', {
			key: 'u',
			ctrlKey: true,
			bubbles: true,
			cancelable: true,
		});
		screen.getByRole('button', { name: 'Surface toolbar' }).dispatchEvent(backgroundShortcut);

		expect(backgroundShortcut.defaultPrevented).toBe(false);
		expect(onTransientScroll).toHaveBeenCalledOnce();
		expect(onPrimaryScroll).not.toHaveBeenCalled();
	});

	it('uses a customized delete shortcut immediately', () => {
		const appShell = createMockAppShell();

		render(KeyboardShortcutsHost, {
			appShell,
			navigation: createMockNavigation(),
			globalShortcuts: { 'delete-chat': { key: 'x', ctrl: true } },
		});

		window.dispatchEvent(new KeyboardEvent('keydown', { key: 'd', ctrlKey: true }));
		window.dispatchEvent(new KeyboardEvent('keydown', { key: 'x', ctrlKey: true }));

		expect(appShell.requestDeleteSelectedChat).toHaveBeenCalledOnce();
	});

	it('does not route a disabled shortcut', () => {
		const appShell = createMockAppShell();

		render(KeyboardShortcutsHost, {
			appShell,
			navigation: createMockNavigation(),
			globalShortcuts: { 'delete-chat': null },
		});

		window.dispatchEvent(new KeyboardEvent('keydown', { key: 'D', ctrlKey: true, shiftKey: true }));

		expect(appShell.requestDeleteSelectedChat).not.toHaveBeenCalled();
	});

	it('leaves Ctrl-D to feed scrolling while Chat owns focus', async () => {
		const appShell = createMockAppShell();
		const navigation = createMockNavigation();

		render(KeyboardShortcutsHost, {
			appShell,
			navigation,
			onToggleCommandMenu: vi.fn(),
			focusOwner: 'chat',
		});

		const input = document.createElement('input');
		document.body.appendChild(input);
		input.focus();

		try {
			input.dispatchEvent(new KeyboardEvent('keydown', { key: 'd', ctrlKey: true, bubbles: true }));
			expect(appShell.requestDeleteSelectedChat).not.toHaveBeenCalled();
		} finally {
			input.remove();
		}
	});

	it('requests delete on Ctrl-Shift-D while Chat owns focus', async () => {
		const appShell = createMockAppShell();
		const navigation = createMockNavigation();

		render(KeyboardShortcutsHost, {
			appShell,
			navigation,
			onToggleCommandMenu: vi.fn(),
			focusOwner: 'chat',
		});

		const input = document.createElement('input');
		document.body.appendChild(input);
		input.focus();

		try {
			input.dispatchEvent(
				new KeyboardEvent('keydown', {
					key: 'D',
					ctrlKey: true,
					shiftKey: true,
					bubbles: true,
				}),
			);
			expect(appShell.requestDeleteSelectedChat).toHaveBeenCalledOnce();
		} finally {
			input.remove();
		}
	});

	it('requests rename on Ctrl-R while Chat owns focus and consumes the browser default', async () => {
		const appShell = createMockAppShell();
		const navigation = createMockNavigation();

		render(KeyboardShortcutsHost, {
			appShell,
			navigation,
			onToggleCommandMenu: vi.fn(),
			focusOwner: 'chat',
		});

		const input = document.createElement('input');
		document.body.appendChild(input);
		input.focus();

		try {
			const event = new KeyboardEvent('keydown', {
				key: 'r',
				ctrlKey: true,
				bubbles: true,
				cancelable: true,
			});
			input.dispatchEvent(event);
			expect(appShell.requestRenameSelectedChat).toHaveBeenCalledOnce();
			expect(event.defaultPrevented).toBe(true);
		} finally {
			input.remove();
		}
	});

	it('renames the focused workflow run on Ctrl-R without touching the selected chat', () => {
		const appShell = createMockAppShell();
		const event = new KeyboardEvent('keydown', {
			key: 'r',
			ctrlKey: true,
			bubbles: true,
			cancelable: true,
		});

		render(KeyboardShortcutsHost, {
			appShell,
			navigation: createMockNavigation(),
			focusOwner: 'workflow-run',
		});
		window.dispatchEvent(event);

		expect(event.defaultPrevented).toBe(true);
		expect(appShell.requestRenameRun).toHaveBeenCalledExactlyOnceWith('run-1');
		expect(appShell.requestRenameSelectedChat).not.toHaveBeenCalled();
	});

	it('emits nothing for the delete-chat binding while a workflow run owns focus', () => {
		const appShell = createMockAppShell();

		render(KeyboardShortcutsHost, {
			appShell,
			navigation: createMockNavigation(),
			focusOwner: 'workflow-run',
		});

		window.dispatchEvent(new KeyboardEvent('keydown', { key: 'D', ctrlKey: true, shiftKey: true }));

		expect(appShell.requestDeleteSelectedChat).not.toHaveBeenCalled();
		expect(appShell.requestRenameRun).not.toHaveBeenCalled();
		expect(appShell.requestRenameSelectedChat).not.toHaveBeenCalled();
	});

	it('moves left between tabs on Ctrl-Shift-J while a workspace window owns focus', () => {
		const appShell = createMockAppShell();
		const navigation = createMockNavigation();
		const onFocusPreviousTab = vi.fn(() => true);

		render(KeyboardShortcutsHost, {
			appShell,
			navigation,
			onToggleCommandMenu: vi.fn(),
			focusOwner: 'chat',
			onFocusPreviousTab,
		});

		const event = new KeyboardEvent('keydown', {
			key: 'j',
			ctrlKey: true,
			shiftKey: true,
			cancelable: true,
		});
		window.dispatchEvent(event);

		expect(onFocusPreviousTab).toHaveBeenCalledOnce();
		expect(event.defaultPrevented).toBe(true);
		expect(navigation.requestNavigateChatAbove).not.toHaveBeenCalled();
	});

	it('moves right between tabs on Ctrl-Shift-L while a workspace window owns focus', () => {
		const appShell = createMockAppShell();
		const navigation = createMockNavigation();
		const onFocusNextTab = vi.fn(() => true);

		render(KeyboardShortcutsHost, {
			appShell,
			navigation,
			onToggleCommandMenu: vi.fn(),
			focusOwner: 'chat',
			onFocusNextTab,
		});

		window.dispatchEvent(new KeyboardEvent('keydown', { key: 'l', ctrlKey: true, shiftKey: true }));

		expect(onFocusNextTab).toHaveBeenCalledOnce();
		expect(navigation.requestNavigateChatBelow).not.toHaveBeenCalled();
	});

	it('cycles workspace window focus on Ctrl-Shift-O', () => {
		const onCycleWindowFocus = vi.fn();
		const event = new KeyboardEvent('keydown', {
			key: 'o',
			ctrlKey: true,
			shiftKey: true,
			cancelable: true,
		});

		render(KeyboardShortcutsHost, {
			appShell: createMockAppShell(),
			navigation: createMockNavigation(),
			onCycleWindowFocus,
		});

		window.dispatchEvent(event);

		expect(onCycleWindowFocus).toHaveBeenCalledOnce();
		expect(event.defaultPrevented).toBe(true);
	});

	it.each([
		['chat-list', 'button', 'Surface toolbar'],
		['chat', 'button', 'Surface toolbar'],
		['file', 'textbox', 'File editor input'],
		['terminal', 'textbox', 'Terminal input'],
	] as const)(
		'toggles fullscreen from %s without leaking the chord to focused content',
		(focusOwner, role, accessibleName) => {
			const onToggleWindowFullscreen = vi.fn(async () => undefined);
			render(KeyboardShortcutsHost, {
				appShell: createMockAppShell(),
				navigation: createMockNavigation(),
				focusOwner,
				onToggleWindowFullscreen,
				onPrimaryScroll: vi.fn(),
			});
			const target = screen.getByRole(role, { name: accessibleName });
			const localHandler = vi.fn();
			target.addEventListener('keydown', localHandler);
			const event = fullscreenKey();
			target.dispatchEvent(event);
			expect(onToggleWindowFullscreen).toHaveBeenCalledOnce();
			expect(event.defaultPrevented).toBe(true);
			expect(localHandler).not.toHaveBeenCalled();
			const repeated = fullscreenKey({ repeat: true });
			target.dispatchEvent(repeated);
			expect(onToggleWindowFullscreen).toHaveBeenCalledOnce();
			expect(repeated.defaultPrevented).toBe(true);
			expect(localHandler).not.toHaveBeenCalled();
		},
	);

	it('updates fullscreen bindings immediately and honors disable', async () => {
		const onToggleWindowFullscreen = vi.fn(async () => undefined);
		const { rerender } = render(KeyboardShortcutsHost, {
			appShell: createMockAppShell(),
			navigation: createMockNavigation(),
			onToggleWindowFullscreen,
		});
		await rerender({ globalShortcuts: { 'toggle-window-fullscreen': { key: 'x', meta: true } } });
		const defaultShortcut = fullscreenKey();
		window.dispatchEvent(defaultShortcut);
		expect(defaultShortcut.defaultPrevented).toBe(false);
		expect(onToggleWindowFullscreen).not.toHaveBeenCalled();
		window.dispatchEvent(
			fullscreenKey({ key: 'x', metaKey: true, ctrlKey: false, shiftKey: false }),
		);
		expect(onToggleWindowFullscreen).toHaveBeenCalledOnce();
		await rerender({ globalShortcuts: { 'toggle-window-fullscreen': null } });
		window.dispatchEvent(
			fullscreenKey({ key: 'x', metaKey: true, ctrlKey: false, shiftKey: false }),
		);
		window.dispatchEvent(fullscreenKey());
		expect(onToggleWindowFullscreen).toHaveBeenCalledOnce();
	});

	it.each(['confirmation', 'application-dialog', 'file-dialog'] as const)(
		'does not toggle behind a surface-owned %s',
		(transientKind) => {
			const onToggleWindowFullscreen = vi.fn(async () => undefined);
			render(KeyboardShortcutsHost, {
				appShell: createMockAppShell(),
				navigation: createMockNavigation(),
				onToggleWindowFullscreen,
				transientKind,
				transientSurface: true,
			});
			const event = fullscreenKey();
			screen.getByRole('textbox', { name: 'Transient input' }).dispatchEvent(event);
			expect(event.defaultPrevented).toBe(false);
			expect(onToggleWindowFullscreen).not.toHaveBeenCalled();
		},
	);

	it('leaves fullscreen shortcuts alone on mobile and during composition', async () => {
		const onToggleWindowFullscreen = vi.fn(async () => undefined);
		const { rerender } = render(KeyboardShortcutsHost, {
			appShell: createMockAppShell(),
			navigation: createMockNavigation(),
			onToggleWindowFullscreen,
			isMobile: true,
		});
		const mobile = fullscreenKey();
		window.dispatchEvent(mobile);
		expect(mobile.defaultPrevented).toBe(false);
		await rerender({ isMobile: false });
		const composing = fullscreenKey({ isComposing: true });
		window.dispatchEvent(composing);
		expect(composing.defaultPrevented).toBe(false);
		expect(onToggleWindowFullscreen).not.toHaveBeenCalled();
	});

	it('respects locally owned fullscreen chords', () => {
		const onToggleWindowFullscreen = vi.fn(async () => undefined);
		const onLocalKeydown = vi.fn();
		render(KeyboardShortcutsHost, {
			appShell: createMockAppShell(),
			navigation: createMockNavigation(),
			onToggleWindowFullscreen,
			localShortcutOwner: () => true,
			onLocalKeydown,
		});
		const event = fullscreenKey();
		screen.getByRole('button', { name: 'Local shortcut target' }).dispatchEvent(event);
		expect(event.defaultPrevented).toBe(false);
		expect(onLocalKeydown).toHaveBeenCalledOnce();
		expect(onToggleWindowFullscreen).not.toHaveBeenCalled();
	});

	it('reports rejected fullscreen transitions', async () => {
		const error = new Error('Fullscreen transition failed');
		const onShortcutError = vi.fn();
		render(KeyboardShortcutsHost, {
			appShell: createMockAppShell(),
			navigation: createMockNavigation(),
			onShortcutError,
			onToggleWindowFullscreen: async () => {
				throw error;
			},
		});
		window.dispatchEvent(fullscreenKey());
		await Promise.resolve();
		expect(onShortcutError).toHaveBeenCalledWith(error);
	});

	it('navigates chat items on Ctrl-Shift-P and Ctrl-Shift-N while the chat list owns focus', () => {
		const appShell = createMockAppShell();
		const navigation = createMockNavigation();
		const onToggleCommandMenu = vi.fn();

		render(KeyboardShortcutsHost, {
			appShell,
			navigation,
			onToggleCommandMenu,
		});

		window.dispatchEvent(new KeyboardEvent('keydown', { key: 'p', ctrlKey: true, shiftKey: true }));
		window.dispatchEvent(new KeyboardEvent('keydown', { key: 'n', ctrlKey: true, shiftKey: true }));

		expect(navigation.requestNavigateChatAbove).toHaveBeenCalledOnce();
		expect(navigation.requestNavigateChatBelow).toHaveBeenCalledOnce();
		expect(onToggleCommandMenu).not.toHaveBeenCalled();
		expect(appShell.requestNewChat).not.toHaveBeenCalled();
	});

	it('keeps unshifted Ctrl-P assigned to Command Palette', () => {
		const onToggleCommandMenu = vi.fn();

		render(KeyboardShortcutsHost, {
			appShell: createMockAppShell(),
			navigation: createMockNavigation(),
			onToggleCommandMenu,
		});

		window.dispatchEvent(new KeyboardEvent('keydown', { key: 'p', ctrlKey: true }));

		expect(onToggleCommandMenu).toHaveBeenCalledOnce();
	});

	it('defers locally owned editor chords before global commands run', () => {
		const appShell = createMockAppShell();
		const onToggleCommandMenu = vi.fn();
		const onLocalKeydown = vi.fn();
		render(KeyboardShortcutsHost, {
			appShell,
			navigation: createMockNavigation(),
			onToggleCommandMenu,
			focusOwner: 'chat',
			localShortcutOwner: (event) =>
				event.ctrlKey && ['a', 'e', 'p', 'n'].includes(event.key.toLowerCase()),
			onLocalKeydown,
		});
		const target = screen.getByRole('button', { name: 'Local shortcut target' });
		const previousLine = new KeyboardEvent('keydown', {
			key: 'p',
			ctrlKey: true,
			bubbles: true,
			cancelable: true,
		});
		const nextLine = new KeyboardEvent('keydown', {
			key: 'n',
			ctrlKey: true,
			bubbles: true,
			cancelable: true,
		});

		target.dispatchEvent(previousLine);
		target.dispatchEvent(nextLine);

		expect(previousLine.defaultPrevented).toBe(false);
		expect(nextLine.defaultPrevented).toBe(false);
		expect(onLocalKeydown).toHaveBeenCalledTimes(2);
		expect(onToggleCommandMenu).not.toHaveBeenCalled();
		expect(appShell.requestNewChat).not.toHaveBeenCalled();
	});

	it('lets a locally owned editor close Find before its file dialog', () => {
		const onTransientEscape = vi.fn();
		const onLocalKeydown = vi.fn();
		render(KeyboardShortcutsHost, {
			appShell: createMockAppShell(),
			navigation: createMockNavigation(),
			focusOwner: 'chat',
			transientKind: 'file-dialog',
			transientSurface: true,
			localShortcutOwner: (event) => event.key === 'Escape',
			onLocalKeydown,
			onTransientEscape,
		});

		screen
			.getByRole('textbox', { name: 'Transient input' })
			.dispatchEvent(
				new KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true }),
			);

		expect(onLocalKeydown).toHaveBeenCalledOnce();
		expect(onTransientEscape).not.toHaveBeenCalled();
	});

	it('lets the top transient consume Escape before a local editor owner', () => {
		const onTransientEscape = vi.fn();
		const onLocalKeydown = vi.fn();
		render(KeyboardShortcutsHost, {
			appShell: createMockAppShell(),
			navigation: createMockNavigation(),
			focusOwner: 'chat',
			transientKind: 'application-dialog',
			transientSurface: true,
			localShortcutOwner: () => true,
			onLocalKeydown,
			onTransientEscape,
		});

		screen.getByRole('textbox', { name: 'Transient input' }).dispatchEvent(
			new KeyboardEvent('keydown', {
				key: 'Escape',
				bubbles: true,
				cancelable: true,
			}),
		);

		expect(onTransientEscape).toHaveBeenCalledOnce();
		expect(onLocalKeydown).not.toHaveBeenCalled();
	});

	it.each([{ isComposing: true }, { keyCode: 229 }, { key: 'Process' }])('keeps composing input inside a modal editor (%j)', (composition) => {
		const onTransientEscape = vi.fn();
		const onLocalKeydown = vi.fn();
		render(KeyboardShortcutsHost, {
			appShell: createMockAppShell(),
			navigation: createMockNavigation(),
			focusOwner: 'chat',
			transientKind: 'application-dialog',
			transientSurface: true,
			localShortcutOwner: (event) => event.isComposing,
			onLocalKeydown,
			onTransientEscape,
		});
		const escape = new KeyboardEvent('keydown', {
			key: 'Escape',
			bubbles: true,
			cancelable: true,
		});
		for (const [key, value] of Object.entries(composition)) {
			Object.defineProperty(escape, key, { value });
		}

		screen.getByRole('textbox', { name: 'Transient input' }).dispatchEvent(escape);

		expect(onTransientEscape).not.toHaveBeenCalled();
		expect(onLocalKeydown).toHaveBeenCalledOnce();
		expect(escape.defaultPrevented).toBe(false);
		expect(screen.getByRole('dialog')).toBeTruthy();
	});

	it('leaves global shortcuts to a main-inert modal without a surface owner', () => {
		const appShell = createMockAppShell();
		const onToggleCommandMenu = vi.fn();
		const onTransientScroll = vi.fn();
		render(KeyboardShortcutsHost, {
			appShell,
			navigation: createMockNavigation(),
			onToggleCommandMenu,
			transientKind: 'application-dialog',
			onTransientScroll,
		});
		const input = screen.getByRole('textbox', { name: 'Transient input' });
		const events = [
			new KeyboardEvent('keydown', {
				key: 'p',
				ctrlKey: true,
				bubbles: true,
				cancelable: true,
			}),
			new KeyboardEvent('keydown', {
				key: ',',
				ctrlKey: true,
				bubbles: true,
				cancelable: true,
			}),
			new KeyboardEvent('keydown', {
				key: 'n',
				ctrlKey: true,
				bubbles: true,
				cancelable: true,
			}),
			new KeyboardEvent('keydown', {
				key: 'd',
				ctrlKey: true,
				bubbles: true,
				cancelable: true,
			}),
		];

		for (const event of events) input.dispatchEvent(event);

		expect(events.every((event) => !event.defaultPrevented)).toBe(true);
		expect(onToggleCommandMenu).not.toHaveBeenCalled();
		expect(appShell.openSettings).not.toHaveBeenCalled();
		expect(appShell.requestNewChat).not.toHaveBeenCalled();
		expect(onTransientScroll).not.toHaveBeenCalled();
	});

	it('stops local handlers after scrolling a Chat-owned main-inert modal', () => {
		const onTransientScroll = vi.fn();
		render(KeyboardShortcutsHost, {
			appShell: createMockAppShell(),
			navigation: createMockNavigation(),
			transientKind: 'application-dialog',
			transientSurfaceId: CHAT_SURFACE_ID,
			onTransientScroll,
		});
		const input = screen.getByRole('textbox', { name: 'Transient input' });
		const localHandler = vi.fn();
		input.addEventListener('keydown', localHandler);
		const event = new KeyboardEvent('keydown', {
			key: 'd',
			ctrlKey: true,
			bubbles: true,
			cancelable: true,
		});

		input.dispatchEvent(event);

		expect(event.defaultPrevented).toBe(true);
		expect(onTransientScroll).toHaveBeenCalledOnce();
		expect(onTransientScroll).toHaveBeenCalledWith('later');
		expect(localHandler).not.toHaveBeenCalled();
	});

	it.each([
		['P', 'N'],
		['J', 'L'],
	] as const)(
		'navigates from a focused chat input with Ctrl-Shift-%s and Ctrl-Shift-%s',
		(above, below) => {
			const navigation = createMockNavigation();
			const binding = (key: string) => ({ key: key.toLowerCase(), ctrl: true, shift: true });
			const first = assignGlobalShortcut({}, 'navigate-chat-above', binding(above));
			const { overrides } = assignGlobalShortcut(
				first.overrides,
				'navigate-chat-below',
				binding(below),
			);
			const onFocusPreviousTab = vi.fn(() => true);
			const onFocusNextTab = vi.fn(() => true);
			render(KeyboardShortcutsHost, {
				appShell: createMockAppShell(),
				navigation,
				focusOwner: 'chat',
				globalShortcuts: overrides,
				onFocusPreviousTab,
				onFocusNextTab,
			});

			const input = screen.getByRole('textbox', { name: 'Chat input' });
			input.addEventListener('keydown', (event) => event.stopPropagation());
			input.focus();
			for (const key of [above, below]) {
				const event = new KeyboardEvent('keydown', {
					key,
					ctrlKey: true,
					shiftKey: true,
					bubbles: true,
					cancelable: true,
				});
				input.dispatchEvent(event);
				expect(event.defaultPrevented).toBe(true);
			}
			expect(navigation.requestNavigateChatAbove).toHaveBeenCalledOnce();
			expect(navigation.requestNavigateChatBelow).toHaveBeenCalledOnce();
			expect(onFocusPreviousTab).not.toHaveBeenCalled();
			expect(onFocusNextTab).not.toHaveBeenCalled();
		},
	);

	it('leaves remapped navigation keys to a modal owned by the chat', () => {
		const navigation = createMockNavigation();
		render(KeyboardShortcutsHost, {
			appShell: createMockAppShell(),
			navigation,
			focusOwner: 'chat',
			transientKind: 'application-dialog',
			transientSurfaceId: CHAT_SURFACE_ID,
			globalShortcuts: { 'navigate-chat-above': { key: 'arrowup', alt: true } },
		});
		const input = screen.getByRole('textbox', { name: 'Transient input' });
		const event = new KeyboardEvent('keydown', {
			key: 'ArrowUp',
			altKey: true,
			bubbles: true,
			cancelable: true,
		});

		input.dispatchEvent(event);

		expect(event.defaultPrevented).toBe(false);
		expect(navigation.requestNavigateChatAbove).not.toHaveBeenCalled();
	});

	it('prevents composer submission when Ctrl-Enter navigates chats', () => {
		const navigation = createMockNavigation();
		render(KeyboardShortcutsHost, {
			appShell: createMockAppShell(),
			navigation,
			focusOwner: 'chat',
			globalShortcuts: { 'navigate-chat-below': { key: 'enter', ctrl: true } },
		});
		const input = screen.getByRole('textbox', { name: 'Chat input' });
		const composerKeydown = vi.fn();
		input.addEventListener('keydown', composerKeydown);
		const event = new KeyboardEvent('keydown', {
			key: 'Enter',
			ctrlKey: true,
			bubbles: true,
			cancelable: true,
		});

		input.dispatchEvent(event);

		expect(event.defaultPrevented).toBe(true);
		expect(navigation.requestNavigateChatBelow).toHaveBeenCalledOnce();
		expect(composerKeydown).not.toHaveBeenCalled();
	});

	it.each(['file', 'terminal', 'browser'] as const)(
		'leaves chat navigation keys to the %s surface',
		(focusOwner) => {
			const navigation = createMockNavigation();
			render(KeyboardShortcutsHost, { appShell: createMockAppShell(), navigation, focusOwner });
			for (const key of ['P', 'N']) {
				const event = new KeyboardEvent('keydown', {
					key,
					ctrlKey: true,
					shiftKey: true,
					cancelable: true,
				});
				window.dispatchEvent(event);
				expect(event.defaultPrevented).toBe(false);
			}
			expect(navigation.requestNavigateChatAbove).not.toHaveBeenCalled();
			expect(navigation.requestNavigateChatBelow).not.toHaveBeenCalled();
		},
	);

	it('keeps Ctrl-N assigned to New Chat', () => {
		const appShell = createMockAppShell();
		const navigation = createMockNavigation();

		render(KeyboardShortcutsHost, {
			appShell,
			navigation,
			onToggleCommandMenu: vi.fn(),
		});

		window.dispatchEvent(new KeyboardEvent('keydown', { key: 'n', ctrlKey: true }));

		expect(appShell.requestNewChat).toHaveBeenCalledOnce();
		expect(navigation.requestNavigateChatBelow).not.toHaveBeenCalled();
	});

	it('leaves Ctrl-P and Ctrl-N to an explicitly targeted terminal surface', () => {
		const appShell = createMockAppShell();
		const onToggleCommandMenu = vi.fn();
		render(KeyboardShortcutsHost, {
			appShell,
			navigation: createMockNavigation(),
			onToggleCommandMenu,
			focusOwner: 'terminal',
		});
		const terminalInput = screen.getByRole('textbox', { name: 'Terminal input' });
		const previousHistory = new KeyboardEvent('keydown', {
			key: 'p',
			ctrlKey: true,
			bubbles: true,
			cancelable: true,
		});
		const nextHistory = new KeyboardEvent('keydown', {
			key: 'n',
			ctrlKey: true,
			bubbles: true,
			cancelable: true,
		});

		terminalInput.dispatchEvent(previousHistory);
		terminalInput.dispatchEvent(nextHistory);

		expect(previousHistory.defaultPrevented).toBe(false);
		expect(nextHistory.defaultPrevented).toBe(false);
		expect(onToggleCommandMenu).not.toHaveBeenCalled();
		expect(appShell.requestNewChat).not.toHaveBeenCalled();
	});

	it('leaves Ctrl-Comma to an explicitly targeted terminal surface', () => {
		const appShell = createMockAppShell();
		render(KeyboardShortcutsHost, {
			appShell,
			navigation: createMockNavigation(),
			focusOwner: 'terminal',
		});
		const terminalInput = screen.getByRole('textbox', { name: 'Terminal input' });
		const event = new KeyboardEvent('keydown', {
			key: ',',
			ctrlKey: true,
			bubbles: true,
			cancelable: true,
		});

		terminalInput.dispatchEvent(event);

		expect(event.defaultPrevented).toBe(false);
		expect(appShell.openSettings).not.toHaveBeenCalled();
	});

	it('opens settings with Meta-Comma while a terminal owns input', () => {
		const appShell = createMockAppShell();
		render(KeyboardShortcutsHost, {
			appShell,
			navigation: createMockNavigation(),
			focusOwner: 'terminal',
		});
		const terminalInput = screen.getByRole('textbox', { name: 'Terminal input' });
		const event = new KeyboardEvent('keydown', {
			key: ',',
			metaKey: true,
			bubbles: true,
			cancelable: true,
		});

		terminalInput.dispatchEvent(event);

		expect(event.defaultPrevented).toBe(true);
		expect(appShell.openSettings).toHaveBeenCalledOnce();
	});

	it('leaves Ctrl-U and Ctrl-D untouched inside a terminal surface', () => {
		const onPrimaryScroll = vi.fn();
		render(KeyboardShortcutsHost, {
			appShell: createMockAppShell(),
			navigation: createMockNavigation(),
			focusOwner: 'terminal',
			onPrimaryScroll,
		});
		const terminalInput = screen.getByRole('textbox', { name: 'Terminal input' });
		const up = new KeyboardEvent('keydown', {
			key: 'u',
			ctrlKey: true,
			bubbles: true,
			cancelable: true,
		});
		const down = new KeyboardEvent('keydown', {
			key: 'd',
			ctrlKey: true,
			bubbles: true,
			cancelable: true,
		});

		terminalInput.dispatchEvent(up);
		terminalInput.dispatchEvent(down);

		expect(up.defaultPrevented).toBe(false);
		expect(down.defaultPrevented).toBe(false);
		expect(onPrimaryScroll).not.toHaveBeenCalled();
	});

	it('leaves page shortcuts to a focused browser tab but keeps window navigation', () => {
		const onPrimaryScroll = vi.fn();
		const onCycleWindowFocus = vi.fn();
		const appShell = createMockAppShell();
		render(KeyboardShortcutsHost, {
			appShell,
			navigation: createMockNavigation(),
			focusOwner: 'browser',
			onPrimaryScroll,
			onCycleWindowFocus,
		});
		const pageInput = screen.getByRole('textbox', { name: 'Browser page input' });
		const pageKeys = [
			{ key: 'u', ctrlKey: true },
			{ key: 'd', ctrlKey: true },
			{ key: 'n', ctrlKey: true },
		].map((init) => new KeyboardEvent('keydown', { ...init, bubbles: true, cancelable: true }));
		for (const event of pageKeys) pageInput.dispatchEvent(event);
		expect(pageKeys.map((event) => event.defaultPrevented)).toEqual([false, false, false]);
		expect(onPrimaryScroll).not.toHaveBeenCalled();
		expect(appShell.requestNewChat).not.toHaveBeenCalled();

		const cycle = new KeyboardEvent('keydown', {
			key: 'o',
			ctrlKey: true,
			shiftKey: true,
			bubbles: true,
			cancelable: true,
		});
		pageInput.dispatchEvent(cycle);
		expect(cycle.defaultPrevented).toBe(true);
		expect(onCycleWindowFocus).toHaveBeenCalledOnce();
	});

	it('keeps Meta-P global while a terminal owns input', () => {
		const onToggleCommandMenu = vi.fn();
		render(KeyboardShortcutsHost, {
			appShell: createMockAppShell(),
			navigation: createMockNavigation(),
			onToggleCommandMenu,
			focusOwner: 'terminal',
		});
		const terminalInput = screen.getByRole('textbox', { name: 'Terminal input' });

		terminalInput.dispatchEvent(
			new KeyboardEvent('keydown', {
				key: 'p',
				metaKey: true,
				bubbles: true,
				cancelable: true,
			}),
		);

		expect(onToggleCommandMenu).toHaveBeenCalledOnce();
	});

	it('does not use the old tab chords for chat-list navigation', () => {
		const navigation = createMockNavigation();

		render(KeyboardShortcutsHost, {
			appShell: createMockAppShell(),
			navigation,
			onToggleCommandMenu: vi.fn(),
		});

		window.dispatchEvent(new KeyboardEvent('keydown', { key: 'j', ctrlKey: true, shiftKey: true }));
		window.dispatchEvent(new KeyboardEvent('keydown', { key: 'l', ctrlKey: true, shiftKey: true }));

		expect(navigation.requestNavigateChatAbove).not.toHaveBeenCalled();
		expect(navigation.requestNavigateChatBelow).not.toHaveBeenCalled();
	});

	it.each(['f', '/', '[', ']'])(
		'leaves disabled file shortcut Ctrl-%s to the browser or focused content',
		(key) => {
			const execute = vi.fn(async () => false);
			render(KeyboardShortcutsHost, {
				appShell: createMockAppShell(),
				navigation: createMockNavigation(),
				focusOwner: 'file',
				commands: { execute, isEnabled: () => false },
			});
			const event = new KeyboardEvent('keydown', { key, ctrlKey: true, cancelable: true });

			window.dispatchEvent(event);

			expect(event.defaultPrevented).toBe(false);
			expect(execute).not.toHaveBeenCalled();
		},
	);

	it.each([
		['ArrowLeft', 'file.navigate-back'],
		['ArrowRight', 'file.navigate-forward'],
	])('suppresses browser navigation for disabled file history %s', (key, command) => {
		const execute = vi.fn(async () => false);
		render(KeyboardShortcutsHost, {
			appShell: createMockAppShell(),
			navigation: createMockNavigation(),
			focusOwner: 'file',
			commands: { execute, isEnabled: () => false },
		});
		const event = new KeyboardEvent('keydown', { key, altKey: true, cancelable: true });
		window.dispatchEvent(event);
		expect(event.defaultPrevented).toBe(true);
		expect(execute).toHaveBeenCalledWith(command, {
			viewId: 'file-session',
			surfaceId: 'file:file-session',
		});
	});

	it('still suppresses native Save when the file command is disabled', () => {
		render(KeyboardShortcutsHost, {
			appShell: createMockAppShell(),
			navigation: createMockNavigation(),
			focusOwner: 'file',
			commands: { execute: vi.fn(async () => false), isEnabled: () => false },
		});
		const event = new KeyboardEvent('keydown', { key: 's', ctrlKey: true, cancelable: true });

		window.dispatchEvent(event);

		expect(event.defaultPrevented).toBe(true);
	});

	it('does not route Ctrl-S to Chat while a confirmation owns focus', async () => {
		const appShell = createMockAppShell();
		render(KeyboardShortcutsHost, {
			appShell,
			navigation: createMockNavigation(),
			focusOwner: 'chat',
			transientKind: 'confirmation',
		});
		const input = screen.getByRole('textbox', { name: 'Transient input' });
		input.focus();
		const event = new KeyboardEvent('keydown', {
			key: 's',
			ctrlKey: true,
			bubbles: true,
			cancelable: true,
		});

		input.dispatchEvent(event);

		expect(event.defaultPrevented).toBe(false);
		expect(appShell.openSidebarSearch).not.toHaveBeenCalled();
	});

	it('does not route Cmd-S to a file surface while an application dialog owns focus', async () => {
		const onFileSave = vi.fn();
		render(KeyboardShortcutsHost, {
			appShell: createMockAppShell(),
			navigation: createMockNavigation(),
			focusOwner: 'file',
			transientKind: 'application-dialog',
			onFileSave,
		});
		const input = screen.getByRole('textbox', { name: 'Transient input' });
		input.focus();
		const event = new KeyboardEvent('keydown', {
			key: 's',
			metaKey: true,
			bubbles: true,
			cancelable: true,
		});

		input.dispatchEvent(event);

		expect(event.defaultPrevented).toBe(false);
		expect(onFileSave).not.toHaveBeenCalled();
	});

	it('routes Cmd-S to a file surface hosted by the active file dialog', async () => {
		const onFileSave = vi.fn();
		render(KeyboardShortcutsHost, {
			appShell: createMockAppShell(),
			navigation: createMockNavigation(),
			focusOwner: 'file',
			transientKind: 'file-dialog',
			transientSurface: true,
			onFileSave,
		});
		const input = screen.getByRole('textbox', { name: 'Transient input' });
		input.focus();

		input.dispatchEvent(
			new KeyboardEvent('keydown', {
				key: 's',
				metaKey: true,
				bubbles: true,
				cancelable: true,
			}),
		);

		expect(onFileSave).toHaveBeenCalledOnce();
	});

	it.each(['menu', 'popover'] as const)(
		'keeps nonmodal %s shortcuts routed to their workspace owner',
		(transientKind) => {
			const appShell = createMockAppShell();
			render(KeyboardShortcutsHost, {
				appShell,
				navigation: createMockNavigation(),
				focusOwner: 'chat',
				transientKind,
			});
			const input = screen.getByRole('textbox', { name: 'Transient input' });
			input.focus();

			input.dispatchEvent(
				new KeyboardEvent('keydown', {
					key: 's',
					ctrlKey: true,
					bubbles: true,
					cancelable: true,
				}),
			);

			expect(appShell.openSidebarSearch).toHaveBeenCalledOnce();
		},
	);
});
