import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { afterEach, describe, expect, it, vi } from 'vitest';

const controller = vi.hoisted(() => ({
	open: vi.fn(),
	close: vi.fn(),
	save: vi.fn(async () => true),
}));

vi.mock('$lib/preambles/chat-selection-controller.svelte.js', () => ({
	ChatPreambleSelectionController: class {
		status = 'ready';
		error = null;
		projectionError = null;
		conflict = false;
		partialWarning = null;
		baseIds = [];
		draftIds = [];
		projection = { catalogRevision: 0, eligiblePreambles: [], unavailable: [] };
		executorId = 'local';
		canonicalProjectPath = '/workspace/project';
		saving = false;
		canSave = true;

		open(target: unknown): void {
			controller.open(target);
		}

		close(): void {
			controller.close();
		}

		save(): Promise<boolean> {
			return controller.save();
		}

		move(): void {}
		remove(): void {}
		add(): void {}
		refreshBase(): Promise<void> {
			return Promise.resolve();
		}
	},
}));

const ChatPreambleSelectionDialogTestHost = (
	await import('./ChatPreambleSelectionDialogTestHost.svelte')
).default;

afterEach(() => {
	cleanup();
	vi.clearAllMocks();
});

describe('ChatPreambleSelectionDialog', () => {
	it('uses captured target, shows selection title and footer hint, saves and closes on Save', async () => {
		controller.save.mockResolvedValue(true);
		render(ChatPreambleSelectionDialogTestHost);

		const dialog = await screen.findByRole('dialog', {
			name: 'Prompts & scripts in this chat',
		});
		expect(controller.open).toHaveBeenCalledWith({
			chatId: '1783725900000200',
			transcriptViewId: 'view-a',
		});
		expect(
			dialog.querySelector('[data-slot="chat-preamble-selection-scroll-body"]'),
		).not.toBeNull();
		expect(document.querySelector('[data-slot="chat-preamble-selection-hint"]')).not.toBeNull();
		expect(
			document.querySelector('[data-slot="chat-preamble-selection-manage-catalog"]'),
		).toBeNull();
		expect(document.querySelector('[data-slot="chat-preamble-selection-cancel"]')).toBeNull();
		expect(screen.getByRole('searchbox', { name: 'Search' })).toBeTruthy();

		await fireEvent.click(screen.getByRole('button', { name: 'Save' }));
		await waitFor(() => expect(controller.save).toHaveBeenCalledOnce());
		await waitFor(() =>
			expect(document.querySelector('[data-slot="chat-preamble-selection-dialog"]')).toBeNull(),
		);
	});

	it('closes controller on destroy', async () => {
		const rendered = render(ChatPreambleSelectionDialogTestHost);
		await screen.findByRole('dialog', { name: 'Prompts & scripts in this chat' });
		rendered.unmount();
		expect(controller.close).toHaveBeenCalledOnce();
	});
});
