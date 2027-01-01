import { globalPreamble } from '$lib/components/preambles/__tests__/preamble-fixtures.js';
import { ChatPreambleSelectionController } from '$lib/preambles/chat-selection-controller.svelte.js';
import ScriptGroupPicker from '../ScriptGroupPicker.svelte';
import * as client from '$lib/api/client.js';
import * as chatApi from '$lib/api/chat-preambles.js';
import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/svelte';
import { tick } from 'svelte';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { AppShellStore } from '$lib/stores/app-shell.svelte';
import type { PreambleSelectionPreviewResponse } from '$lib/api/chat-preambles.js';
import type { PreamblesStore } from '$lib/preambles/preambles-store.svelte.js';
import { PREAMBLE_FILE_CONTEXT_SEPARATOR } from '$shared/preambles';
import type {
	Preamble,
	PreambleId,
	PreambleSelectionProjection,
	PreamblesSnapshot,
} from '$shared/preambles';
import ChatPreambleSelectionTestHost from './ChatPreambleSelectionTestHost.svelte';

const ID_ELIGIBLE: PreambleId = '3502b645-222b-49d2-ac39-1c91f9fb1174';
const ID_DISABLED: PreambleId = '80becfa6-c9c7-4b31-9190-fd23c0bedf9c';
const ID_SCOPED: PreambleId = '936903ad-8b98-43eb-a7d4-c17ce0dc18d8';
const ID_MISSING: PreambleId = 'fd16ec93-5395-4edc-9a57-7808203f73c7';

function slot(name: string): HTMLElement {
	const element = document.querySelector<HTMLElement>(`[data-slot="${name}"]`);
	if (!element) throw new Error(`Missing data slot: ${name}`);
	return element;
}

function slots(name: string): HTMLElement[] {
	return [...document.querySelectorAll<HTMLElement>(`[data-slot="${name}"]`)];
}

function slotText(root: HTMLElement, name: string): string {
	return root.querySelector<HTMLElement>(`[data-slot="${name}"]`)?.textContent?.trim() ?? '';
}

function preamble(id: PreambleId, title: string, overrides: Partial<Preamble> = {}): Preamble {
	return {
		id,
		enabled: true,
		title,
		content: `Synthetic body for ${title}`,
		scope: { type: 'global' },
		agentIds: [],
		tagFilter: { mode: 'any', tags: [] },
		createdAt: '2029-01-01T00:00:00.000Z',
		updatedAt: '2029-01-01T00:00:00.000Z',
		...overrides,
	};
}

function snapshot(): PreamblesSnapshot {
	return {
		revision: 4,
		preambles: [
			preamble(ID_ELIGIBLE, 'Eligible conventions'),
			preamble(ID_DISABLED, 'Disabled conventions', { enabled: false }),
			preamble(ID_SCOPED, 'Scoped conventions', {
				scope: {
					type: 'project-paths',
					rules: [{ projectPath: '/workspace/other', includeNested: true }],
				},
			}),
		],
	};
}

const unavailableProjection: PreambleSelectionProjection = {
	catalogRevision: 4,
	eligiblePreambles: [{ id: ID_DISABLED, title: 'Disabled conventions' }],
	unavailable: [{ id: ID_MISSING, reason: 'missing' }],
};

function resolvedProjection(ids: readonly PreambleId[]): PreambleSelectionProjection {
	const preambles = snapshot().preambles;
	return {
		catalogRevision: 4,
		eligiblePreambles: ids.map((id) => {
			const entry = preambles.find((preamble) => preamble.id === id);
			if (!entry) throw new Error(`Missing test preamble: ${id}`);
			return { id, title: entry.title };
		}),
		unavailable: [],
	};
}

function automaticPreviewResponse(
	ids: readonly PreambleId[],
	catalogRevision = 4,
): PreambleSelectionPreviewResponse {
	const projection = resolvedProjection(ids);
	return {
		success: true,
		canonicalProjectPath: '/workspace/project',
		orderedPreambleIds: [...ids],
		projection: { ...projection, catalogRevision },
	};
}

afterEach(() => cleanup());

describe('ChatPreambleSelectionPanel', () => {
	it('renders retained missing selections and offers non-automatic entries without a badge', async () => {
		const remove = vi.fn();
		const move = vi.fn();
		render(ChatPreambleSelectionTestHost, {
			snapshot: snapshot(),
			draftIds: [ID_MISSING, ID_DISABLED],
			projection: unavailableProjection,
			onRemove: remove,
			onMove: move,
		});

		const rows = slots('chat-preamble-selection-row');
		expect(rows).toHaveLength(3);
		const nonAutoRow = rows.find((row) => row.textContent?.includes('Disabled conventions'))!;
		expect(nonAutoRow.textContent).not.toContain('Manual only');
		expect((within(nonAutoRow).getByRole('switch') as HTMLButtonElement).disabled).toBe(false);
		const missingRow = slot('chat-preamble-selection-missing-row');
		expect(within(missingRow).getByText('Deleted or unavailable')).toBeTruthy();
		expect(within(missingRow).getByRole('button', { name: 'Move up' }).hasAttribute('disabled')).toBe(true);
		await fireEvent.click(within(missingRow).getByRole('button', { name: 'Move down' }));
		expect(move).toHaveBeenCalledWith(ID_MISSING, 'down');
		await fireEvent.click(within(missingRow).getByRole('switch', { name: /Remove/ }));
		expect(remove).toHaveBeenCalledWith(ID_MISSING);
	});

	it('allows manual-only and project-scoped candidates when picked by hand', async () => {
		const add = vi.fn();
		render(ChatPreambleSelectionTestHost, {
			snapshot: snapshot(),
			draftIds: [ID_ELIGIBLE],
			projection: {
				catalogRevision: 4,
				eligiblePreambles: [{ id: ID_ELIGIBLE, title: 'Eligible conventions' }],
				unavailable: [],
			},
			onAdd: add,
		});

		const candidates = slots('chat-preamble-selection-row');
		const manualOnly = candidates.find((row) => row.textContent?.includes('Disabled conventions'))!;
		const scoped = candidates.find((row) => row.textContent?.includes('Scoped conventions'))!;
		expect(screen.queryByText('Manual only')).toBeNull();
		expect(screen.queryByText('Outside this project')).toBeNull();
		expect((within(manualOnly).getByRole('switch') as HTMLButtonElement).disabled).toBe(false);
		expect((within(scoped).getByRole('switch') as HTMLButtonElement).disabled).toBe(false);
		await fireEvent.click(within(scoped).getByRole('switch'));
		expect(add).toHaveBeenCalledWith(ID_SCOPED);
	});

	it('disables switches and gives per-instance described messages for reserved separator texts', () => {
		const separatorPreamble = preamble(ID_SCOPED, 'Separator text', {
			content: 'Body' + PREAMBLE_FILE_CONTEXT_SEPARATOR + 'context',
		});
		for (let index = 0; index < 2; index += 1) {
			render(ChatPreambleSelectionTestHost, {
				snapshot: { revision: 4, preambles: [separatorPreamble] },
				draftIds: [],
				projection: resolvedProjection([]),
			});
		}

		const switches = slots('chat-preamble-selection-row').map((row) =>
			within(row).getByRole('switch'),
		);
		expect(switches).toHaveLength(2);
		const described = switches.map((sw) => sw.getAttribute('aria-describedby'));
		expect(new Set(described).size).toBe(2);
		for (const sw of switches) {
			expect((sw as HTMLButtonElement).disabled).toBe(true);
		}
		for (const id of described) {
			if (!id) throw new Error('Reserved separator switch missing description');
			expect(document.getElementById(id)?.textContent).toContain('reserved file-context separator');
		}
	});

	it('allows removing an already-selected entry containing the reserved separator', async () => {
		const remove = vi.fn();
		const separatorPreamble = preamble(ID_SCOPED, 'Separator text', {
			content: 'Body' + PREAMBLE_FILE_CONTEXT_SEPARATOR + 'context',
		});
		render(ChatPreambleSelectionTestHost, {
			snapshot: { revision: 4, preambles: [separatorPreamble] },
			draftIds: [ID_SCOPED],
			projection: resolvedProjection([ID_SCOPED]),
			onRemove: remove,
		});
		const sw = within(slots('chat-preamble-selection-row')[0]!).getByRole('switch') as HTMLButtonElement;
		expect(sw.disabled).toBe(false);
		await fireEvent.click(sw);
		expect(remove).toHaveBeenCalledWith(ID_SCOPED);
	});

	it('orders selected entries first then Add and hides move buttons while searching', async () => {
		const move = vi.fn();
		const remove = vi.fn();
		render(ChatPreambleSelectionTestHost, {
			snapshot: snapshot(),
			draftIds: [ID_DISABLED, ID_ELIGIBLE],
			projection: {
				catalogRevision: 4,
				eligiblePreambles: [
					{ id: ID_DISABLED, title: 'Disabled conventions' },
					{ id: ID_ELIGIBLE, title: 'Eligible conventions' },
				],
				unavailable: [],
			},
			onMove: move,
			onRemove: remove,
		});

		const titles = () =>
			slots('chat-preamble-selection-row').map((row) =>
				slotText(row, 'chat-preamble-selection-row-title'),
			);
		expect(titles()).toEqual([
			'Disabled conventions',
			'Eligible conventions',
			'Scoped conventions',
		]);
		expect(screen.getByRole('heading', { name: 'Add' })).toBeTruthy();
		expect(screen.queryByText('Manual only')).toBeNull();

		await fireEvent.click(screen.getAllByRole('button', { name: 'Move up' })[1]!);
		expect(move).toHaveBeenCalledWith(ID_ELIGIBLE, 'up');

		await fireEvent.input(screen.getByRole('searchbox', { name: 'Search' }), {
			target: { value: 'Disabled' },
		});
		expect(titles()).toEqual(['Disabled conventions']);
		expect(screen.queryByRole('button', { name: 'Move up' })).toBeNull();
		await fireEvent.input(screen.getByRole('searchbox', { name: 'Search' }), {
			target: { value: '' },
		});

		const firstSwitch = within(slots('chat-preamble-selection-row')[0]!).getByRole('switch');
		expect((firstSwitch as HTMLButtonElement).disabled).toBe(false);
		await fireEvent.click(firstSwitch);
		expect(remove).toHaveBeenCalledWith(ID_DISABLED);
	});

	it('disables additional candidates when retained selections reach the limit', () => {
		const ids = Array.from(
			{ length: 101 },
			(_, index) => `00000000-0000-4000-8000-${index.toString(16).padStart(12, '0')}`,
		);
		const selectedIds = ids.slice(0, 100);
		const catalogIds = [...selectedIds.slice(1), ids[100]!];
		render(ChatPreambleSelectionTestHost, {
			snapshot: {
				revision: 4,
				preambles: catalogIds.map((id, index) => preamble(id, `Prompt ${index + 1}`)),
			},
			draftIds: selectedIds,
			projection: {
				catalogRevision: 4,
				eligiblePreambles: selectedIds.map((id, index) => ({
					id,
					title: `Prompt ${index + 1}`,
				})),
				unavailable: [],
			},
		});

		const message = 'Maximum of 100 selected. Remove one to add another.';
		expect(screen.getByText(message)).toBeTruthy();
		const candidate = within(slots('chat-preamble-selection-row').at(-1)!).getByRole('switch');
		expect((candidate as HTMLButtonElement).disabled).toBe(true);
		expect(
			document.getElementById(candidate.getAttribute('aria-describedby')!)?.textContent?.trim(),
		).toBe(message);
	});
});

describe('NewChatPreamblePicker', () => {
	it('keeps untouched defaults automatic for Ctrl+Enter and Apply', async () => {
		const apply = vi.fn();
		const close = vi.fn();
		render(ChatPreambleSelectionTestHost, {
			mode: 'new-chat',
			snapshot: snapshot(),
			draftIds: [ID_ELIGIBLE],
			projection: resolvedProjection([ID_ELIGIBLE]),
			onApplyExplicit: apply,
			onClose: close,
		});

		const dialog = slot('new-chat-preamble-selection-dialog');
		await fireEvent.keyDown(dialog, { key: 'Enter', ctrlKey: true });
		expect(apply).not.toHaveBeenCalled();
		expect(close).toHaveBeenCalledExactlyOnceWith(false);
	});

	it('freezes a touched draft through the shared keyboard submission gate', async () => {
		const apply = vi.fn();
		render(ChatPreambleSelectionTestHost, {
			mode: 'new-chat',
			snapshot: snapshot(),
			draftIds: [ID_ELIGIBLE],
			projection: resolvedProjection([ID_ELIGIBLE]),
			onApplyExplicit: apply,
		});

		const eligibleRow = slots('chat-preamble-selection-row').find((row) =>
			row.textContent?.includes('Eligible conventions'),
		)!;
		await fireEvent.click(within(eligibleRow).getByRole('switch', { name: /Remove/ }));
		await fireEvent.keyDown(slot('new-chat-preamble-selection-dialog'), {
			key: 'Enter',
			ctrlKey: true,
		});
		expect(apply).toHaveBeenCalledWith([]);
	});

	it('keeps Reset to defaults local until Apply', async () => {
		const applyDefaults = vi.fn();
		const close = vi.fn();
		const loadAutomaticPreview = vi.fn().mockResolvedValue(automaticPreviewResponse([ID_ELIGIBLE]));
		render(ChatPreambleSelectionTestHost, {
			mode: 'new-chat',
			snapshot: snapshot(),
			draftIds: [ID_DISABLED],
			choice: { mode: 'explicit', orderedPreambleIds: [ID_DISABLED] },
			projection: unavailableProjection,
			onApplyDefaults: applyDefaults,
			onLoadAutomaticPreview: loadAutomaticPreview,
			onClose: close,
		});

		await fireEvent.click(slot('new-chat-preamble-reset-defaults'));
		await waitFor(() => {
			const eligibleRow = slots('chat-preamble-selection-row').find((row) =>
				row.textContent?.includes('Eligible conventions'),
			)!;
			expect(within(eligibleRow).getByRole('switch').getAttribute('aria-checked')).toBe('true');
		});
		expect(loadAutomaticPreview).toHaveBeenCalledOnce();
		expect(applyDefaults).not.toHaveBeenCalled();
		expect(close).not.toHaveBeenCalled();

		await fireEvent.click(slot('new-chat-preamble-apply'));
		expect(applyDefaults).toHaveBeenCalledOnce();
		expect(close).toHaveBeenCalledExactlyOnceWith(true);
	});

	it('disables Reset to defaults when an automatic preview cannot be loaded', async () => {
		const loadAutomaticPreview = vi.fn();
		render(ChatPreambleSelectionTestHost, {
			mode: 'new-chat',
			snapshot: snapshot(),
			draftIds: [ID_DISABLED],
			choice: { mode: 'explicit', orderedPreambleIds: [ID_DISABLED] },
			projection: unavailableProjection,
			canLoadAutomaticPreview: false,
			onLoadAutomaticPreview: loadAutomaticPreview,
		});

		const reset = slot('new-chat-preamble-reset-defaults') as HTMLButtonElement;
		expect(reset.disabled).toBe(true);
		await fireEvent.click(reset);
		expect(loadAutomaticPreview).not.toHaveBeenCalled();
		expect(document.querySelector('[data-slot="new-chat-preamble-preview-retry"]')).toBeNull();
	});

	it('discards a local Reset to defaults on Close', async () => {
		const applyDefaults = vi.fn();
		const close = vi.fn();
		render(ChatPreambleSelectionTestHost, {
			mode: 'new-chat',
			snapshot: snapshot(),
			draftIds: [ID_DISABLED],
			choice: { mode: 'explicit', orderedPreambleIds: [ID_DISABLED] },
			projection: unavailableProjection,
			onApplyDefaults: applyDefaults,
			onLoadAutomaticPreview: async () => automaticPreviewResponse([ID_ELIGIBLE]),
			onClose: close,
		});

		await fireEvent.click(slot('new-chat-preamble-reset-defaults'));
		await waitFor(() => {
			expect((slot('new-chat-preamble-apply') as HTMLButtonElement).disabled).toBe(false);
		});
		await fireEvent.click(screen.getByRole('button', { name: 'Close' }));

		expect(applyDefaults).not.toHaveBeenCalled();
		expect(close).toHaveBeenCalledExactlyOnceWith(false);
	});

	it('discards a pending Reset preview when the picker closes and reopens', async () => {
		let resolveAutomaticPreview!: (preview: PreambleSelectionPreviewResponse) => void;
		const loadAutomaticPreview = vi.fn(
			() =>
				new Promise<PreambleSelectionPreviewResponse>((resolve) => {
					resolveAutomaticPreview = resolve;
				}),
		);
		const rendered = render(ChatPreambleSelectionTestHost, {
			mode: 'new-chat',
			snapshot: snapshot(),
			draftIds: [ID_DISABLED],
			choice: { mode: 'explicit', orderedPreambleIds: [ID_DISABLED] },
			projection: unavailableProjection,
			onLoadAutomaticPreview: loadAutomaticPreview,
		});

		await fireEvent.click(slot('new-chat-preamble-reset-defaults'));
		await rendered.rerender({ pickerOpen: false });
		await rendered.rerender({ pickerOpen: true });
		resolveAutomaticPreview(automaticPreviewResponse([ID_ELIGIBLE]));

		await waitFor(() => {
			const rows = slots('chat-preamble-selection-row');
			const eligibleRow = rows.find((row) => row.textContent?.includes('Eligible conventions'))!;
			const disabledRow = rows.find((row) => row.textContent?.includes('Disabled conventions'))!;
			expect(within(eligibleRow).getByRole('switch').getAttribute('aria-checked')).toBe('false');
			expect(within(disabledRow).getByRole('switch').getAttribute('aria-checked')).toBe('true');
		});
	});

	it('keeps Apply disabled and offers Retry when a local defaults preview fails', async () => {
		const close = vi.fn();
		const loadAutomaticPreview = vi
			.fn()
			.mockRejectedValueOnce(new Error('preview unavailable'))
			.mockResolvedValueOnce(automaticPreviewResponse([ID_ELIGIBLE]));
		render(ChatPreambleSelectionTestHost, {
			mode: 'new-chat',
			snapshot: snapshot(),
			draftIds: [ID_DISABLED],
			choice: { mode: 'explicit', orderedPreambleIds: [ID_DISABLED] },
			projection: unavailableProjection,
			onLoadAutomaticPreview: loadAutomaticPreview,
			onClose: close,
		});

		await fireEvent.click(slot('new-chat-preamble-reset-defaults'));
		await waitFor(() => {
			expect(slot('new-chat-preamble-preview-status').getAttribute('role')).toBe('alert');
			expect((slot('new-chat-preamble-apply') as HTMLButtonElement).disabled).toBe(true);
		});
		await fireEvent.click(slot('new-chat-preamble-preview-retry'));
		await waitFor(() => {
			expect((slot('new-chat-preamble-apply') as HTMLButtonElement).disabled).toBe(false);
		});
		expect(loadAutomaticPreview).toHaveBeenCalledTimes(2);
		expect(close).not.toHaveBeenCalled();
	});

	it('follows a recovered parent preview after a defaults reload fails', async () => {
		const refresh = vi.fn();
		const rendered = render(ChatPreambleSelectionTestHost, {
			mode: 'new-chat',
			snapshot: snapshot(),
			draftIds: [ID_ELIGIBLE],
			projection: resolvedProjection([ID_ELIGIBLE]),
			onLoadAutomaticPreview: vi.fn().mockRejectedValue(new Error('preview unavailable')),
			onRefreshPreview: refresh,
		});

		const eligibleRow = slots('chat-preamble-selection-row').find((row) =>
			row.textContent?.includes('Eligible conventions'),
		)!;
		await fireEvent.click(within(eligibleRow).getByRole('switch', { name: /Remove/ }));
		await rendered.rerender({ projection: null });
		await fireEvent.click(slot('new-chat-preamble-reset-defaults'));
		await waitFor(() => {
			expect(slot('new-chat-preamble-preview-status').getAttribute('role')).toBe('alert');
		});

		await fireEvent.click(slot('new-chat-preamble-preview-retry'));
		expect(refresh).toHaveBeenCalledOnce();
		await rendered.rerender({
			projection: resolvedProjection([ID_ELIGIBLE]),
		});

		await waitFor(() => {
			expect(document.querySelector('[data-slot="new-chat-preamble-preview-status"]')).toBeNull();
			expect((slot('new-chat-preamble-apply') as HTMLButtonElement).disabled).toBe(false);
			const recoveredRow = slots('chat-preamble-selection-row').find((row) =>
				row.textContent?.includes('Eligible conventions'),
			)!;
			expect(within(recoveredRow).getByRole('switch').getAttribute('aria-checked')).toBe('true');
		});
	});

	it('ignores a failed defaults reload after adopting a recovered parent preview', async () => {
		let rejectAutomaticPreview!: (error: Error) => void;
		const loadAutomaticPreview = vi.fn(
			() =>
				new Promise<PreambleSelectionPreviewResponse>((_resolve, reject) => {
					rejectAutomaticPreview = reject;
				}),
		);
		const rendered = render(ChatPreambleSelectionTestHost, {
			mode: 'new-chat',
			snapshot: snapshot(),
			draftIds: [ID_ELIGIBLE],
			projection: resolvedProjection([ID_ELIGIBLE]),
			onLoadAutomaticPreview: loadAutomaticPreview,
		});

		const eligibleRow = slots('chat-preamble-selection-row').find((row) =>
			row.textContent?.includes('Eligible conventions'),
		)!;
		await fireEvent.click(within(eligibleRow).getByRole('switch', { name: /Remove/ }));
		await rendered.rerender({ projection: null });
		await fireEvent.click(slot('new-chat-preamble-reset-defaults'));
		await waitFor(() => expect(loadAutomaticPreview).toHaveBeenCalledOnce());

		await rendered.rerender({
			projection: resolvedProjection([ID_ELIGIBLE]),
		});
		await waitFor(() => {
			expect(document.querySelector('[data-slot="new-chat-preamble-preview-status"]')).toBeNull();
		});
		rejectAutomaticPreview(new Error('stale preview failure'));
		await Promise.resolve();
		await tick();

		expect(document.querySelector('[data-slot="new-chat-preamble-preview-status"]')).toBeNull();
		expect((slot('new-chat-preamble-apply') as HTMLButtonElement).disabled).toBe(false);
	});

	it('disables Retry when the current path cannot load a preview', async () => {
		const loadAutomaticPreview = vi.fn().mockRejectedValue(new Error('preview unavailable'));
		const rendered = render(ChatPreambleSelectionTestHost, {
			mode: 'new-chat',
			snapshot: snapshot(),
			draftIds: [ID_DISABLED],
			choice: { mode: 'explicit', orderedPreambleIds: [ID_DISABLED] },
			projection: unavailableProjection,
			onLoadAutomaticPreview: loadAutomaticPreview,
		});

		await fireEvent.click(slot('new-chat-preamble-reset-defaults'));
		await waitFor(() => {
			expect(slot('new-chat-preamble-preview-status').getAttribute('role')).toBe('alert');
		});
		await rendered.rerender({ canLoadAutomaticPreview: false });

		const retry = slot('new-chat-preamble-preview-retry') as HTMLButtonElement;
		expect(retry.disabled).toBe(true);
		await fireEvent.click(retry);
		expect(loadAutomaticPreview).toHaveBeenCalledOnce();
	});

	it('follows refreshed defaults while untouched', async () => {
		const apply = vi.fn();
		const rendered = render(ChatPreambleSelectionTestHost, {
			mode: 'new-chat',
			snapshot: snapshot(),
			draftIds: [ID_ELIGIBLE],
			projection: resolvedProjection([ID_ELIGIBLE]),
			onApplyExplicit: apply,
		});

		await rendered.rerender({
			projection: resolvedProjection([ID_ELIGIBLE, ID_SCOPED]),
		});

		await waitFor(() => {
			const scopedRow = slots('chat-preamble-selection-row').find((row) =>
				row.textContent?.includes('Scoped conventions'),
			)!;
			expect(within(scopedRow).getByRole('switch').getAttribute('aria-checked')).toBe('true');
		});
		await fireEvent.click(slot('new-chat-preamble-apply'));
		expect(apply).not.toHaveBeenCalled();
	});

	it('retains untouched defaults while a refreshed preview is pending', async () => {
		const apply = vi.fn();
		const rendered = render(ChatPreambleSelectionTestHost, {
			mode: 'new-chat',
			snapshot: snapshot(),
			draftIds: [ID_ELIGIBLE],
			projection: resolvedProjection([ID_ELIGIBLE]),
			onApplyExplicit: apply,
		});

		await rendered.rerender({ previewLoading: true, projection: null });
		const pendingRows = slots('chat-preamble-selection-row');
		const pendingEligibleRow = pendingRows.find((row) =>
			row.textContent?.includes('Eligible conventions'),
		)!;
		const pendingScopedRow = pendingRows.find((row) =>
			row.textContent?.includes('Scoped conventions'),
		)!;
		expect(within(pendingEligibleRow).getByRole('switch').getAttribute('aria-checked')).toBe(
			'true',
		);
		expect((within(pendingScopedRow).getByRole('switch') as HTMLButtonElement).disabled).toBe(true);

		await fireEvent.click(within(pendingScopedRow).getByRole('switch'));
		await rendered.rerender({
			previewLoading: false,
			projection: resolvedProjection([ID_ELIGIBLE, ID_SCOPED]),
		});

		await waitFor(() => {
			const resolvedRows = slots('chat-preamble-selection-row');
			const resolvedScopedRow = resolvedRows.find((row) =>
				row.textContent?.includes('Scoped conventions'),
			)!;
			expect(within(resolvedScopedRow).getByRole('switch').getAttribute('aria-checked')).toBe(
				'true',
			);
		});
		await fireEvent.click(slot('new-chat-preamble-apply'));
		expect(apply).not.toHaveBeenCalled();
	});

	it('retains untouched defaults and offers retry after preview refresh fails', async () => {
		const apply = vi.fn();
		const refresh = vi.fn();
		const rendered = render(ChatPreambleSelectionTestHost, {
			mode: 'new-chat',
			snapshot: snapshot(),
			draftIds: [ID_ELIGIBLE],
			projection: resolvedProjection([ID_ELIGIBLE]),
			onApplyExplicit: apply,
			onRefreshPreview: refresh,
		});

		await rendered.rerender({ previewLoading: true, projection: null });
		await rendered.rerender({ previewLoading: false, projection: null });

		const failedRows = slots('chat-preamble-selection-row');
		const failedEligibleRow = failedRows.find((row) =>
			row.textContent?.includes('Eligible conventions'),
		)!;
		const failedScopedRow = failedRows.find((row) =>
			row.textContent?.includes('Scoped conventions'),
		)!;
		expect(within(failedEligibleRow).getByRole('switch').getAttribute('aria-checked')).toBe('true');
		expect((within(failedScopedRow).getByRole('switch') as HTMLButtonElement).disabled).toBe(true);
		expect(slot('new-chat-preamble-preview-status').getAttribute('role')).toBe('alert');

		await fireEvent.click(slot('new-chat-preamble-preview-retry'));
		expect(refresh).toHaveBeenCalledOnce();
		await fireEvent.click(slot('new-chat-preamble-apply'));
		expect(apply).not.toHaveBeenCalled();
	});

	it('filters rows by search and preserves draft changes when search clears', async () => {
		const close = vi.fn();
		render(ChatPreambleSelectionTestHost, {
			mode: 'new-chat',
			snapshot: snapshot(),
			draftIds: [ID_ELIGIBLE, ID_DISABLED],
			projection: resolvedProjection([ID_ELIGIBLE, ID_DISABLED]),
			onClose: close,
		});

		const findRow = (text: string) =>
			slots('chat-preamble-selection-row').find((row) => row.textContent?.includes(text));
		await fireEvent.click(within(findRow('Eligible conventions')!).getByRole('switch'));
		expect(
			within(findRow('Eligible conventions')!).getByRole('switch').getAttribute('aria-checked'),
		).toBe('false');

		const search = screen.getByRole('searchbox', { name: 'Search' });
		await fireEvent.input(search, { target: { value: 'Scoped' } });
		expect(findRow('Eligible conventions')).toBeUndefined();
		expect(findRow('Scoped conventions')).toBeTruthy();

		await fireEvent.input(search, { target: { value: '' } });
		expect(
			within(findRow('Eligible conventions')!).getByRole('switch').getAttribute('aria-checked'),
		).toBe('false');
		expect(close).not.toHaveBeenCalled();
	});

	it('refreshes a local defaults draft when the catalog updates in flight', async () => {
		let preambles!: PreamblesStore;
		let resolveRefresh!: (preview: PreambleSelectionPreviewResponse) => void;
		const loadAutomaticPreview = vi
			.fn()
			.mockResolvedValueOnce(automaticPreviewResponse([ID_ELIGIBLE]))
			.mockReturnValueOnce(
				new Promise<PreambleSelectionPreviewResponse>((resolve) => {
					resolveRefresh = resolve;
				}),
			);
		render(ChatPreambleSelectionTestHost, {
			mode: 'new-chat',
			snapshot: snapshot(),
			draftIds: [ID_DISABLED],
			choice: { mode: 'explicit', orderedPreambleIds: [ID_DISABLED] },
			projection: unavailableProjection,
			onLoadAutomaticPreview: loadAutomaticPreview,
			onPreambles: (value) => {
				preambles = value;
			},
		});

		await fireEvent.click(slot('new-chat-preamble-reset-defaults'));
		await waitFor(() => {
			expect((slot('new-chat-preamble-apply') as HTMLButtonElement).disabled).toBe(false);
		});
		preambles.applySnapshot({ ...snapshot(), revision: 5 });
		await waitFor(() => expect(loadAutomaticPreview).toHaveBeenCalledTimes(2));
		resolveRefresh(automaticPreviewResponse([]));
		await waitFor(() => {
			const eligibleRow = slots('chat-preamble-selection-row').find((row) =>
				row.textContent?.includes('Eligible conventions'),
			)!;
			expect(within(eligibleRow).getByRole('switch').getAttribute('aria-checked')).toBe('false');
		});
	});

	it('refreshes a stale defaults draft when the first catalog snapshot arrives', async () => {
		let resolveCatalog!: (snapshot: PreamblesSnapshot) => void;
		const loadPreambles = vi.fn(
			() =>
				new Promise<PreamblesSnapshot>((resolve) => {
					resolveCatalog = resolve;
				}),
		);
		let resolveInitialPreview!: (preview: PreambleSelectionPreviewResponse) => void;
		const loadAutomaticPreview = vi
			.fn()
			.mockReturnValueOnce(
				new Promise<PreambleSelectionPreviewResponse>((resolve) => {
					resolveInitialPreview = resolve;
				}),
			)
			.mockResolvedValueOnce(automaticPreviewResponse([], 5));
		render(ChatPreambleSelectionTestHost, {
			mode: 'new-chat',
			snapshot: null,
			loadPreambles,
			draftIds: [ID_DISABLED],
			choice: { mode: 'explicit', orderedPreambleIds: [ID_DISABLED] },
			projection: unavailableProjection,
			onLoadAutomaticPreview: loadAutomaticPreview,
		});

		await fireEvent.click(slot('new-chat-preamble-reset-defaults'));
		await waitFor(() => expect(loadAutomaticPreview).toHaveBeenCalledOnce());
		resolveInitialPreview(automaticPreviewResponse([ID_ELIGIBLE], 4));
		await waitFor(() => {
			expect((slot('new-chat-preamble-apply') as HTMLButtonElement).disabled).toBe(false);
		});

		resolveCatalog({ ...snapshot(), revision: 5 });
		await waitFor(() => expect(loadAutomaticPreview).toHaveBeenCalledTimes(2));
		expect(loadPreambles).toHaveBeenCalledOnce();
		await waitFor(() => {
			const eligibleRow = slots('chat-preamble-selection-row').find((row) =>
				row.textContent?.includes('Eligible conventions'),
			)!;
			expect(within(eligibleRow).getByRole('switch').getAttribute('aria-checked')).toBe('false');
		});
	});
});

describe('script group transitions', () => {
	const member = ID_ELIGIBLE + ':member';
	const remote = '9f188b65-d3b4-488a-8154-499f42f79978';
	const localScope = {
		type: 'project-paths',
		rules: [{ projectPath: '/workspace/project', includeNested: false }],
	} as const;
	const catalog = {
		revision: 4,
		preambles: [
			preamble(ID_ELIGIBLE, 'Eligible conventions', { content: '', script: 'private_source()' }),
			preamble(ID_DISABLED, 'Disabled conventions', { enabled: false }),
		],
	};
	const preview = {
		name: 'Example',
		groups: {
			default: { guidance: 'Default guidance', signatures: [], exports: [] },
			member: { guidance: 'Member guidance', signatures: ['report()'], exports: ['report'] },
		},
	};

	afterEach(() => { vi.restoreAllMocks(); });

	it('aborts superseded group previews and ignores their late responses', async () => {
		let finish!: (value: unknown) => void;
		const first = new Promise<unknown>((resolve) => { finish = resolve; });
		const post = vi.spyOn(client, 'apiPost').mockReturnValueOnce(first).mockResolvedValueOnce(preview);
		const props = { script: 'before', selection: member, disabled: false, onSelect: vi.fn() };
		const rendered = render(ScriptGroupPicker, props);
		await waitFor(() => expect(post).toHaveBeenCalledOnce());
		const initial = post.mock.calls[0]![2]!.signal!;
		await rendered.rerender({ ...props, script: 'after' });
		expect(initial.aborted).toBe(true);
		expect(await screen.findByText('Member guidance')).toBeTruthy();
		finish({ name: 'Old', groups: { default: preview.groups.default } });
		await first;
		await tick();
		expect(screen.getByText('Member guidance')).toBeTruthy();
		const latest = post.mock.calls[1]![2]!.signal!;
		rendered.unmount();
		expect(latest.aborted).toBe(true);
	});

	it('retains and allows selecting a local named script entry on a remote new chat', async () => {
		vi.spyOn(client, 'apiPost').mockResolvedValue(preview);
		render(ChatPreambleSelectionTestHost, {
			mode: 'new-chat',
			snapshot: { revision: 4, preambles: [{ ...catalog.preambles[0]!, scope: localScope }] },
			draftIds: [member], choice: { mode: 'explicit', orderedPreambleIds: [member] },
		});
		expect(screen.queryByText('Outside this project')).toBeNull();
		const groupSelect = (await screen.findByRole('combobox')) as HTMLSelectElement;
		expect(groupSelect.value).toBe('member');
		await fireEvent.click(screen.getByRole('switch', { name: /Remove Eligible conventions/ }));
		const add = screen.getByRole('switch', {
			name: /Add Eligible conventions/,
		}) as HTMLButtonElement;
		expect(add.disabled).toBe(false);
	});

	it('turns automatic defaults into an explicit ordered new-chat selection', async () => {
		const post = vi.spyOn(client, 'apiPost').mockResolvedValue(preview);
		const apply = vi.fn();
		render(ChatPreambleSelectionTestHost, {
			mode: 'new-chat',
			snapshot: catalog,
			draftIds: [ID_ELIGIBLE],
			projection: resolvedProjection([ID_ELIGIBLE]),
			onApplyExplicit: apply,
		});
		const picker = await screen.findByRole('combobox');
		expect(post).toHaveBeenCalledWith('/api/v1/preambles/preview', { script: 'private_source()' }, {
			signal: expect.any(AbortSignal),
		});
		expect((picker as HTMLSelectElement).value).toBe('default');
		await fireEvent.change(picker, { target: { value: 'member' } });
		expect(screen.getByText('Member guidance')).toBeTruthy();
		expect(screen.getByText('report()')).toBeTruthy();
		expect(document.body.textContent).not.toContain('private_source()');
		await fireEvent.click(screen.getByRole('switch', { name: /Add Disabled conventions/ }));
		await fireEvent.click(slots('chat-preamble-selection-move-down')[0]!);
		await fireEvent.click(slot('new-chat-preamble-apply'));
		expect(apply).toHaveBeenCalledWith([ID_DISABLED, member]);
	});

	it('refreshes a saved role without discarding in-flight group edits', async () => {
		let store!: PreamblesStore;
		const chatId = '1783725900000200';
		const transcriptViewId = '12345678-1234-4123-8123-123456789abc';
		const target = {
			success: true, chatId, transcriptViewId, executorId: remote,
			canonicalProjectPath: '/workspace/project',
			selection: { revision: 3, orderedPreambleIds: [member] },
		};
		let finish!: (result: unknown) => void;
		const refreshed = new Promise<unknown>((resolve) => { finish = resolve; });
		const get = vi.spyOn(client, 'apiGet')
			.mockResolvedValueOnce({
				...target,
				projection: {
					catalogRevision: 4, eligiblePreambles: [],
					unavailable: [{ id: member, reason: 'missing' }],
				},
			})
			.mockReturnValueOnce(refreshed);
		vi.spyOn(client, 'apiPost').mockResolvedValue(preview);
		render(ChatPreambleSelectionTestHost, {
			mode: 'saved-chat', draftIds: [],
			snapshot: {
				revision: 4,
				preambles: [{ ...catalog.preambles[0]!, scope: localScope }, catalog.preambles[1]!],
			},
			onAppShell: (shell) => shell.openChatPreambleSelection(chatId, transcriptViewId),
			onPreambles: (value) => {
				store = value;
			},
		});
		expect(screen.queryByText('Outside this project')).toBeNull();
		const picker = (await screen.findByRole('combobox')) as HTMLSelectElement;
		await waitFor(() => expect(picker.value).toBe('member'));
		await fireEvent.click(screen.getByRole('switch', { name: /Add Disabled conventions/ }));

		store.applySnapshot({ ...catalog, revision: 5 });
		await waitFor(() => expect(get).toHaveBeenCalledTimes(2));

		const livePicker = (await screen.findByRole('combobox')) as HTMLSelectElement;
		await fireEvent.change(livePicker, { target: { value: 'default' } });
		await tick();
		expect((screen.getByRole('combobox') as HTMLSelectElement).value).toBe('default');
		finish({
			...target,
			projection: {
				catalogRevision: 5,
				eligiblePreambles: [{ id: member, title: 'Eligible conventions' }], unavailable: [],
			},
		});
		await refreshed;
		await tick();
		expect((screen.getByRole('combobox') as HTMLSelectElement).value).toBe('default');
		expect(screen.getByRole('switch', { name: /Remove Disabled conventions/ })).toBeTruthy();
		expect((slot('chat-preamble-selection-save') as HTMLButtonElement).disabled).toBe(false);
		expect(get).toHaveBeenCalledTimes(2);
	});

	it('saves a changed group in place, closes, then reopens and removes the named entry', async () => {
		let shell!: AppShellStore;
		const chatId = '1783725900000200';
		const transcriptViewId = '12345678-1234-4123-8123-123456789abc';
		const namedIds = [member, ID_DISABLED];
		const defaults = [ID_ELIGIBLE, ID_DISABLED];
		vi.spyOn(client, 'apiGet')
			.mockResolvedValueOnce({
				success: true,
				chatId,
				transcriptViewId,
				executorId: remote,
				canonicalProjectPath: '/workspace/project',
				selection: { revision: 3, orderedPreambleIds: namedIds },
				projection: {
					catalogRevision: 4,
					eligiblePreambles: [
						{ id: member, title: 'Eligible conventions' },
						{ id: ID_DISABLED, title: 'Disabled conventions' },
					],
					unavailable: [],
				},
			})
			.mockResolvedValue({
				success: true,
				chatId,
				transcriptViewId,
				executorId: remote,
				canonicalProjectPath: '/workspace/project',
				selection: { revision: 4, orderedPreambleIds: defaults },
				projection: resolvedProjection(defaults),
			});
		vi.spyOn(client, 'apiPost').mockResolvedValue(preview);
		const save = vi.spyOn(chatApi, 'updateChatPreambleSelection').mockImplementation(async (request) => ({
			kind: 'committed',
			response: {
				success: true, commandType: 'chat-preambles-update', status: 'updated',
				chatId, transcriptViewId,
				clientRequestId: request.clientRequestId, clientMessageId: request.clientMessageId,
				mutationRevision: request.expectedRevision + 1, noticeOrdinal: 1,
				selection: { revision: request.expectedRevision + 1, orderedPreambleIds: request.orderedPreambleIds },
				projection: resolvedProjection(request.orderedPreambleIds),
			},
		}));
		const close = vi.spyOn(ChatPreambleSelectionController.prototype, 'close');
		const rendered = render(ChatPreambleSelectionTestHost, {
			mode: 'saved-chat', draftIds: [],
			snapshot: {
				revision: 4,
				preambles: [...catalog.preambles, preamble(ID_SCOPED, 'Local only', { scope: localScope })],
			},
			onAppShell: (value) => {
				shell = value;
				shell.openChatPreambleSelection(chatId, transcriptViewId);
			},
		});
		const dialog = await screen.findByRole('dialog', { name: 'Prompts & scripts in this chat' });
		await within(dialog).findByRole('searchbox', { name: 'Search' });
		expect(slot('chat-preamble-selection-scroll-body')).toBeTruthy();
		expect(slots('chat-preamble-selection-manage-catalog')).toHaveLength(0);
		expect(slots('chat-preamble-selection-cancel')).toHaveLength(0);
		const picker = await screen.findByRole('combobox');
		await waitFor(() => expect((picker as HTMLSelectElement).value).toBe('member'));
		const button = screen.getByRole('button', { name: 'Save' }) as HTMLButtonElement;
		expect(
			(screen.getByRole('switch', { name: /Add Local only/ }) as HTMLButtonElement).disabled,
		).toBe(false);
		expect(slots('chat-preamble-selection-missing-row')).toHaveLength(0);
		expect(button.disabled).toBe(true);
		await fireEvent.change(picker, { target: { value: 'default' } });
		await fireEvent.click(button);
		await waitFor(() => expect(save).toHaveBeenCalledWith(expect.objectContaining({
			chatId, transcriptViewId, expectedRevision: 3, orderedPreambleIds: defaults,
		})));
		expect(save).toHaveBeenCalledOnce();
		await waitFor(() =>
			expect(document.querySelector('[data-slot="chat-preamble-selection-dialog"]')).toBeNull(),
		);

		shell.openChatPreambleSelection(chatId, transcriptViewId);
		const pickerAgain = await screen.findByRole('combobox');
		await waitFor(() => expect((pickerAgain as HTMLSelectElement).value).toBe('default'));
		await fireEvent.change(pickerAgain, { target: { value: 'member' } });
		await fireEvent.click(
			await screen.findByRole('switch', { name: /Remove Eligible conventions/ }),
		);
		expect(screen.queryByRole('combobox')).toBeNull();
		expect(slot('chat-preamble-selection-hint').textContent).toContain(
			'What the agent has read stays in the conversation.',
		);
		await fireEvent.keyDown(slot('chat-preamble-selection-dialog'), { key: 'Enter', ctrlKey: true });
		await waitFor(() =>
			expect(save).toHaveBeenLastCalledWith(
				expect.objectContaining({
					expectedRevision: 4,
					orderedPreambleIds: [ID_DISABLED],
				}),
			),
		);
		expect(save).toHaveBeenCalledTimes(2);
		rendered.unmount();
		expect(close).toHaveBeenCalledOnce();
	});
});

describe('ChatPreambleSelectionPanel Add order', () => {
	it('lists own entries before built-in ones in Add', () => {
		const own = globalPreamble('3502b645-222b-49d2-ac39-1c91f9fb1174', 'Own note', 'Own body');
		const builtin = { ...globalPreamble('80becfa6-c9c7-4b31-9190-fd23c0bedf9c', 'Built note', 'Built body'), builtIn: true as const };
		render(ChatPreambleSelectionTestHost, {
			mode: 'panel',
			snapshot: { revision: 1, preambles: [builtin, own] },
			draftIds: [],
			projection: null,
		});
		const titles = [...document.querySelectorAll('[data-slot="chat-preamble-selection-catalog-rows"] [data-slot="chat-preamble-selection-row-title"]')]
			.map(el => el.textContent?.trim());
		expect(titles).toEqual(['Own note', 'Built note']);
	});
});
