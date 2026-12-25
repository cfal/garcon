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

	it('uses the provided desktop inline-start offset', () => {
		const notifications = new NotificationsStore();
		notifications.info('Saved');

		const { container } = render(NotificationHost, {
			notifications,
			desktopInlineStartPx: 336,
		});

		expect(container.querySelector('section')?.getAttribute('style')).toContain(
			'--notification-inline-start-desktop: 336px',
		);
		expect(container.querySelector('section')?.classList).toContain(
			'top-[calc(var(--app-viewport-offset-top,0px)+env(safe-area-inset-top,0px)+0.75rem)]',
		);
		expect(container.querySelector('section')?.classList).toContain(
			'sm:start-[max(var(--notification-inline-start-desktop),calc(var(--app-viewport-offset-left,0px)+0.75rem))]',
		);
		expect(container.querySelector('section')?.classList).toContain('sm:end-auto');
		expect(container.querySelector('section')?.classList).not.toContain('sm:left-auto');
		expect(container.querySelector('section')?.classList).not.toContain('sm:right-auto');
	});

	it('allows long server addresses to wrap inside the notification', () => {
		const notifications = new NotificationsStore();
		const message = `Connected to server.test/${'synthetic-mount-'.repeat(8)}`;
		notifications.info(message);
		render(NotificationHost, { notifications });
		expect(screen.getByText(message).classList).toContain('break-words');
	});
});
