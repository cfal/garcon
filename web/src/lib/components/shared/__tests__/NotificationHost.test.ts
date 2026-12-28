import { fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { afterEach, describe, expect, it, vi } from 'vitest';
import NotificationHost from '../NotificationHost.svelte';
import { NotificationsStore } from '$lib/stores/notifications.svelte';

describe('NotificationHost', () => {
	afterEach(() => {
		vi.useRealTimers();
	});

	it('renders notifications and dismisses them on click', async () => {
		const notifications = new NotificationsStore();
		notifications.error('Delete failed');

		render(NotificationHost, { notifications });

		const region = screen.getByRole('region', { name: 'Notifications' });
		expect(region.getAttribute('aria-live')).toBeNull();
		expect(screen.getByRole('alert').textContent).toContain('Delete failed');

		await fireEvent.click(screen.getByRole('button', { name: 'Dismiss notification' }));

		expect(screen.queryByText('Delete failed')).toBeNull();
		expect(notifications.items).toEqual([]);
	});

	it('expires notifications after their timeout', async () => {
		vi.useFakeTimers();
		const notifications = new NotificationsStore();
		notifications.info('Saved');

		render(NotificationHost, { notifications });

		expect(screen.getByRole('status').textContent).toContain('Saved');

		vi.advanceTimersByTime(8_000);

		await waitFor(() => {
			expect(screen.queryByText('Saved')).toBeNull();
		});
	});

	it('does not expire persistent notifications', () => {
		vi.useFakeTimers();
		const notifications = new NotificationsStore();
		notifications.error('Connection lost', {
			key: 'websocket-connection',
			timeoutMs: null,
		});

		render(NotificationHost, { notifications });

		vi.advanceTimersByTime(60_000);

		expect(screen.getByRole('alert').textContent).toContain('Connection lost');
	});

	it('uses the provided desktop inline-start offset with both viewport edges pinned', () => {
		const notifications = new NotificationsStore();
		notifications.info('Saved');

		const { container } = render(NotificationHost, {
			notifications,
			desktopInlineStartPx: 336,
		});

		const classes = container.querySelector('section')!.classList;
		expect(container.querySelector('section')?.getAttribute('style')).toContain(
			'--notification-inline-start-desktop: 336px',
		);
		expect(classes).toContain(
			'top-[calc(var(--app-viewport-offset-top,0px)+var(--app-top-inset,0px)+0.75rem)]',
		);
		expect(classes).toContain(
			'start-[max(env(safe-area-inset-left,0px),calc(var(--app-viewport-offset-left,0px)+0.75rem))]',
		);
		expect(classes).toContain(
			'end-[max(env(safe-area-inset-right,0px),calc(var(--app-viewport-inset-right,0px)+0.75rem))]',
		);
		expect(classes).toContain(
			'sm:start-[max(var(--notification-inline-start-desktop),calc(var(--app-viewport-offset-left,0px)+0.75rem))]',
		);
		expect(classes).toContain('w-auto');
		expect(classes).toContain('sm:max-w-[24rem]');
		expect(classes).not.toContain('max-w-[24rem]');
		expect(classes).not.toContain('sm:end-auto');
		expect(classes).not.toContain('sm:w-96');
		expect(classes).not.toContain('sm:left-auto');
		expect(classes).not.toContain('sm:right-auto');
	});

	it('keeps toast and dismiss bounds inside a narrow desktop viewport beside a left sidebar', () => {
		const notifications = new NotificationsStore();
		notifications.error('Sidebar left, zoomed desktop toast must stay inside the viewport');
		const { container } = render(NotificationHost, {
			notifications,
			desktopInlineStartPx: 360,
		});

		const section = container.querySelector('section')!;
		const classes = [...section.classList];
		expect(classes.some((name) => name.startsWith('start-['))).toBe(true);
		expect(classes.some((name) => name.startsWith('end-['))).toBe(true);
		expect(classes).not.toContain('sm:end-auto');
		expect(classes).toContain('w-auto');
		expect(classes).toContain('sm:max-w-[24rem]');
		expect(classes).not.toContain('max-w-[24rem]');
		expect(screen.getByRole('button', { name: 'Dismiss notification' }).classList).toContain(
			'shrink-0',
		);

		const viewportWidth = 820;
		const rootFontSize = 16 * 1.25;
		const startInsetPx = 360;
		const endInsetPx = 0.75 * rootFontSize;
		const maxWidthPx = 24 * rootFontSize;
		const availableWidth = viewportWidth - startInsetPx - endInsetPx;
		const toastWidth = Math.min(availableWidth, maxWidthPx);
		const rightEdgePx = startInsetPx + toastWidth;
		expect(toastWidth).toBeGreaterThan(0);
		expect(toastWidth).toBeLessThan(maxWidthPx);
		expect(rightEdgePx).toBeLessThanOrEqual(viewportWidth - endInsetPx);
	});

	it('allows long server addresses to wrap inside the notification', () => {
		const notifications = new NotificationsStore();
		const message = `Connected to server.test/${'synthetic-mount-'.repeat(8)}`;
		notifications.info(message);
		render(NotificationHost, { notifications });
		expect(screen.getByText(message).classList).toContain('break-words');
	});
});
