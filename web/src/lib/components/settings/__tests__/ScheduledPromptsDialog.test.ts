import { fireEvent, render, screen } from '@testing-library/svelte';
import { describe, expect, it, vi } from 'vitest';
import { createAppShellStore } from '$lib/stores/app-shell.svelte';

vi.mock(
	'../ScheduledPromptsSection.svelte',
	async () => import('./ScheduledPromptsSectionTestStub.svelte'),
);

const ScheduledPromptsDialogTestHost = (await import('./ScheduledPromptsDialogTestHost.svelte'))
	.default;

describe('ScheduledPromptsDialog', () => {
	it('closes the task list before opening the seeded New Chat dialog', async () => {
		const appShell = createAppShellStore();
		appShell.openScheduledPrompts();
		render(ScheduledPromptsDialogTestHost, { appShell });
		await fireEvent.click(screen.getByRole('button', { name: 'Open in new chat' }));
		expect(appShell.showScheduledPrompts).toBe(false);
		expect(appShell.newChatDialogOpen).toBe(true);
		expect(appShell.newChatDialogSeed).toEqual({ prefill: 'Synthetic prompt' });
	});

	it('uses a maximized mobile frame and closes through app shell state', async () => {
		const appShell = createAppShellStore();
		appShell.openScheduledPrompts();
		render(ScheduledPromptsDialogTestHost, { appShell });

		const dialog = screen.getByRole('dialog');
		expect(screen.getByRole('heading', { name: 'Scheduled Prompts' })).toBeTruthy();
		expect(screen.getByText('Scheduled prompts content')).toBeTruthy();
		expect(dialog.className).toContain('h-[var(--app-height,100dvh)]');
		expect(dialog.className).toContain('w-[var(--app-width,100%)]');
		expect(dialog.className).toContain('rounded-none');
		expect(dialog.className).toContain('sm:h-[min(calc(var(--app-height,100dvh)*0.8),44rem)]');

		await fireEvent.click(screen.getByRole('button', { name: 'Close' }));
		expect(appShell.showScheduledPrompts).toBe(false);
	});
});
