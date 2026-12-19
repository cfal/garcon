import { WORKFLOW_SEMANTICS } from '$shared/workflow-types';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type {
	WorkflowBundle,
	WorkflowBundleResponse,
	WorkflowDefinition,
	WorkflowDiagnostic,
	WorkflowValidateResponse,
} from '$shared/workflow-types';
import {
	WorkflowDefinitionBrowser,
	type WorkflowDefinitionApi,
} from '$lib/workflows/definitions/workflow-definition-browser.svelte.js';
import WorkflowDefinitionDetails from '../WorkflowDefinitionDetails.svelte';

afterEach(cleanup);

const DEFINITION_ID = 'definition-synthetic';

function save(
	number: number,
	name = 'Synthetic choice',
	digest = `sha256:synthetic-${number}`,
): WorkflowDefinition {
	return { definitionId: DEFINITION_ID, name, revision: number, bundleDigest: digest };
}

function bundleFor(digest: string): WorkflowBundle {
	return {
		semanticsVersion: WORKFLOW_SEMANTICS,
		entry: 'main.py',
		files: { 'main.py': `# ${digest}` },
	};
}

function validation(diagnostics: readonly WorkflowDiagnostic[] = []): WorkflowValidateResponse {
	return {
		draftRevision: 0,
		bundleDigest: 'sha256:any',
		program: { name: 'Synthetic choice', inputs: { topic: 'text' }, actions: [] },
		diagnostics: [...diagnostics],
	};
}

function api(overrides: Partial<WorkflowDefinitionApi> = {}): WorkflowDefinitionApi {
	const head = save(2);
	const older = save(1);
	return {
		list: async () => ({ definitions: [head] }),
		detail: async () => ({ definition: head, revisions: [head, older] }),
		bundle: async (digest) => ({ bundleDigest: digest, bundle: bundleFor(digest) }),
		validate: async () => validation(),
		...overrides,
	};
}

async function mountDetails(overrides: Partial<WorkflowDefinitionApi> = {}, waitForReady = true) {
	const definitionApi = api(overrides);
	const browser = new WorkflowDefinitionBrowser(definitionApi);
	const props = {
		api: definitionApi,
		browser,
		onopendraft: vi.fn(),
		onstart: vi.fn(),
		onconfigurepr: vi.fn(),
		onconfigureschedule: vi.fn(),
		onrestore: vi.fn(),
		onclose: vi.fn(),
	};
	const loading = browser.selectDefinition(DEFINITION_ID);
	const view = render(WorkflowDefinitionDetails, props);
	await loading;
	if (waitForReady) {
		await waitFor(() =>
			expect(screen.getByRole('button', { name: 'Run latest save' })).toHaveProperty(
				'disabled',
				false,
			),
		);
	}
	return { definitionApi, view, ...props };
}

function element<T extends HTMLElement>(selector: string): T {
	const found = document.querySelector<T>(selector);
	if (!found) throw new Error(`Missing ${selector}`);
	return found;
}

describe('WorkflowDefinitionDetails', () => {
	it('shows the latest save without loading the definition list and uses linked actions', async () => {
		const list = vi.fn(async () => {
			throw new Error('the detail panel must not fetch the definition list');
		});
		const mounted = await mountDetails({ list });
		expect(list).not.toHaveBeenCalled();
		expect(screen.getByRole('button', { name: 'History' }).getAttribute('aria-expanded')).toBe(
			'false',
		);
		expect(document.querySelector('[data-workflow-history]')).toBeNull();
		expect(document.querySelector('[data-workflow-selected-earlier]')).toBeNull();
		expect(screen.queryByRole('button', { name: /Restore this save/ })).toBeNull();
		expect(document.querySelector('[data-workflow-revision-status]')?.textContent).toContain(
			'Synthetic choice is ready.',
		);
		const latestRadio = element<HTMLInputElement>('[data-workflow-latest-save]');
		expect(latestRadio.checked).toBe(true);
		expect(latestRadio.value).toBe('definition-synthetic:2:sha256:synthetic-2');
		const digest = latestRadio.closest('label')?.querySelector('code');
		expect(digest?.getAttribute('title')).toBe('sha256:synthetic-2');
		expect(digest?.textContent).toContain('sha256:synthetic-2');
		await fireEvent.click(screen.getByRole('button', { name: 'Run latest save' }));
		expect(mounted.onstart).toHaveBeenCalledWith(
			expect.objectContaining({
				revision: save(2),
				bundle: bundleFor('sha256:synthetic-2'),
				program: expect.objectContaining({ inputs: { topic: 'text' } }),
			}),
			false,
		);
		await fireEvent.click(screen.getByRole('button', { name: 'Edit latest save' }));
		expect(mounted.onopendraft).toHaveBeenCalledWith(
			expect.objectContaining({ revision: save(2) }),
			false,
		);
		await fireEvent.click(screen.getByRole('button', { name: 'Schedule this save' }));
		expect(mounted.onconfigureschedule).toHaveBeenCalledWith(
			expect.objectContaining({ revision: save(2) }),
		);
		await fireEvent.click(screen.getByRole('button', { name: 'Pull request trigger' }));
		expect(mounted.onconfigurepr).toHaveBeenCalledWith(
			expect.objectContaining({ revision: save(2) }),
			false,
		);
		await fireEvent.click(element<HTMLButtonElement>('[data-workflow-detail-close]'));
		expect(mounted.onclose).toHaveBeenCalledTimes(1);
	});

	it('keeps history collapsed and selects an earlier save with earlier-save actions', async () => {
		const mounted = await mountDetails();
		await fireEvent.click(screen.getByRole('button', { name: 'History' }));
		const row = element<HTMLInputElement>('[data-workflow-revision="1"]');
		const label = row.closest('label');
		expect(label?.textContent).toContain('Synthetic choice');
		expect(label?.textContent).toContain('1 save earlier');
		expect(label?.querySelector('code')?.textContent).toContain('sha256:synthetic-1');
		expect(label?.querySelector('code')?.getAttribute('title')).toBe('sha256:synthetic-1');
		expect(row.value).toBe('definition-synthetic:1:sha256:synthetic-1');
		await fireEvent.click(row);
		await waitFor(() =>
			expect(screen.getByRole('button', { name: 'Run this earlier save' })).toHaveProperty(
				'disabled',
				false,
			),
		);
		expect(document.querySelector('[data-workflow-selected-earlier]')?.textContent).toContain(
			'You are viewing an earlier save.',
		);
		expect(document.querySelector('[data-workflow-revision-status]')?.textContent).toContain(
			'Synthetic choice is ready.',
		);
		await fireEvent.click(screen.getByRole('button', { name: 'Run this earlier save' }));
		expect(mounted.onstart).toHaveBeenCalledWith(
			expect.objectContaining({
				revision: save(1),
				bundle: bundleFor('sha256:synthetic-1'),
			}),
			true,
		);
		await fireEvent.click(screen.getByRole('button', { name: 'Edit as copy' }));
		expect(mounted.onopendraft).toHaveBeenCalledWith(
			expect.objectContaining({ revision: save(1) }),
			true,
		);
		await fireEvent.click(screen.getByRole('button', { name: 'Schedule this save' }));
		expect(mounted.onconfigureschedule).toHaveBeenLastCalledWith(
			expect.objectContaining({ revision: save(1) }),
		);
		await fireEvent.click(screen.getByRole('button', { name: 'Pull request trigger' }));
		expect(mounted.onconfigurepr).toHaveBeenLastCalledWith(
			expect.objectContaining({ revision: save(1) }),
			true,
		);
		expect(screen.getByRole('button', { name: /Restore this save/ })).toBeTruthy();
		await fireEvent.click(element<HTMLInputElement>('[data-workflow-latest-save]'));
		await waitFor(() =>
			expect(screen.getByRole('button', { name: 'Run latest save' })).toBeTruthy(),
		);
		expect(document.querySelector('[data-workflow-selected-earlier]')).toBeNull();
	});

	it('compares pinned saves lazily without changing the launch selection', async () => {
		const olderReply = Promise.withResolvers<WorkflowBundleResponse>();
		const bundle = vi.fn(async (digest: string) => {
			if (digest === 'sha256:synthetic-1') return olderReply.promise;
			return { bundleDigest: digest, bundle: bundleFor(digest) };
		});
		const mounted = await mountDetails({ bundle });
		const select = element<HTMLSelectElement>('[data-workflow-compare-select]');
		expect(select.value).toBe('');
		expect(bundle).toHaveBeenCalledTimes(1);
		expect(bundle).toHaveBeenCalledWith('sha256:synthetic-2', expect.any(AbortSignal));
		await fireEvent.change(select, {
			target: { value: 'definition-synthetic:1:sha256:synthetic-1' },
		});
		expect(bundle).toHaveBeenCalledWith('sha256:synthetic-1', expect.any(AbortSignal));
		expect(document.querySelector('[data-workflow-compare-result]')?.textContent).toContain(
			'Loading workflow',
		);
		expect(mounted.browser.selectedRevision).toEqual(save(2));
		olderReply.resolve({
			bundleDigest: 'sha256:synthetic-1',
			bundle: bundleFor('sha256:synthetic-1'),
		});
		await waitFor(() => {
			expect(screen.getByLabelText('Previous').textContent).toContain('sha256:synthetic-1');
			expect(screen.getByLabelText('Current').textContent).toContain('sha256:synthetic-2');
		});
		await fireEvent.click(screen.getByRole('button', { name: 'Run latest save' }));
		expect(mounted.onstart).toHaveBeenCalledWith(
			expect.objectContaining({ revision: save(2) }),
			false,
		);
	});

	it('offers comparing an earlier save with the latest save in chronological order', async () => {
		const mounted = await mountDetails();
		await fireEvent.click(screen.getByRole('button', { name: 'History' }));
		await fireEvent.click(element<HTMLInputElement>('[data-workflow-revision="1"]'));
		await waitFor(() =>
			expect(screen.getByRole('button', { name: 'Run this earlier save' })).toHaveProperty(
				'disabled',
				false,
			),
		);
		await fireEvent.click(screen.getByRole('button', { name: 'Compare with latest save' }));
		await waitFor(() => {
			expect(screen.getByLabelText('Previous').textContent).toContain('sha256:synthetic-1');
			expect(screen.getByLabelText('Current').textContent).toContain('sha256:synthetic-2');
		});
		expect(element<HTMLSelectElement>('[data-workflow-compare-select]').value).toBe(
			'definition-synthetic:2:sha256:synthetic-2',
		);
		expect(mounted.browser.selectedRevision).toEqual(save(1));
	});

	it('discards a stale comparison reply when the selected save changes', async () => {
		const staleReply = Promise.withResolvers<WorkflowBundleResponse>();
		let olderCalls = 0;
		const bundle = vi.fn(async (digest: string) => {
			if (digest === 'sha256:synthetic-1' && olderCalls++ === 0) return staleReply.promise;
			return { bundleDigest: digest, bundle: bundleFor(digest) };
		});
		const mounted = await mountDetails({ bundle });
		await fireEvent.change(element<HTMLSelectElement>('[data-workflow-compare-select]'), {
			target: { value: 'definition-synthetic:1:sha256:synthetic-1' },
		});
		await fireEvent.click(screen.getByRole('button', { name: 'History' }));
		await fireEvent.click(element<HTMLInputElement>('[data-workflow-revision="1"]'));
		await waitFor(() => expect(mounted.browser.selectedRevision).toEqual(save(1)));
		await waitFor(() =>
			expect(screen.getByRole('button', { name: 'Run this earlier save' })).toHaveProperty(
				'disabled',
				false,
			),
		);
		expect(document.querySelector('[data-workflow-compare-result]')).toBeNull();
		staleReply.resolve({
			bundleDigest: 'sha256:synthetic-1',
			bundle: bundleFor('sha256:synthetic-1'),
		});
		await Promise.resolve();
		await waitFor(() =>
			expect(document.querySelector('[data-workflow-compare-result]')).toBeNull(),
		);
		expect(screen.queryByLabelText('Previous')).toBeNull();
	});

	it('requires an explicit restore review showing prior and current saves', async () => {
		const latestReply = Promise.withResolvers<WorkflowBundleResponse>();
		let latestCalls = 0;
		const bundle = vi.fn(async (digest: string) => {
			if (digest === 'sha256:synthetic-2' && latestCalls++ === 1) return latestReply.promise;
			return { bundleDigest: digest, bundle: bundleFor(digest) };
		});
		const mounted = await mountDetails({ bundle });
		await fireEvent.click(screen.getByRole('button', { name: 'History' }));
		await fireEvent.click(element<HTMLInputElement>('[data-workflow-revision="1"]'));
		await waitFor(() =>
			expect(screen.getByRole('button', { name: 'Run this earlier save' })).toHaveProperty(
				'disabled',
				false,
			),
		);
		await fireEvent.click(screen.getByRole('button', { name: /Restore this save/ }));
		expect(screen.getByRole('button', { name: 'Restore into draft' })).toHaveProperty(
			'disabled',
			true,
		);
		expect(element('[data-workflow-restore-prior]').textContent).toContain('Synthetic choice');
		expect(element('[data-workflow-restore-prior]').textContent).toContain('1 save earlier');
		expect(element('[data-workflow-restore-prior]').textContent).toContain('sha256:synthetic-1');
		expect(element('[data-workflow-restore-current]').textContent).toContain('Latest save');
		expect(element('[data-workflow-restore-current]').textContent).toContain('sha256:synthetic-2');
		expect(element('[data-workflow-restore-confirm]').textContent).toContain('Loading workflow');
		latestReply.resolve({
			bundleDigest: 'sha256:synthetic-2',
			bundle: bundleFor('sha256:synthetic-2'),
		});
		await waitFor(() =>
			expect(screen.getByRole('button', { name: 'Restore into draft' })).toHaveProperty(
				'disabled',
				false,
			),
		);
		await waitFor(() => {
			expect(screen.getByLabelText('Previous').textContent).toContain('sha256:synthetic-1');
			expect(screen.getByLabelText('Current').textContent).toContain('sha256:synthetic-2');
		});
		await fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));
		expect(mounted.onrestore).not.toHaveBeenCalled();
		expect(screen.getByRole('button', { name: 'Run this earlier save' })).toBeTruthy();
		await fireEvent.click(screen.getByRole('button', { name: /Restore this save/ }));
		await waitFor(() =>
			expect(screen.getByRole('button', { name: 'Restore into draft' })).toHaveProperty(
				'disabled',
				false,
			),
		);
		await fireEvent.click(screen.getByRole('button', { name: 'Restore into draft' }));
		expect(mounted.onrestore).toHaveBeenCalledWith(
			expect.objectContaining({
				revision: save(1),
				bundle: bundleFor('sha256:synthetic-1'),
			}),
			save(2),
		);
	});

	it('allows retrying the restore comparison when the latest save cannot be loaded', async () => {
		let latestCalls = 0;
		const bundle = vi.fn(async (digest: string) => {
			if (digest === 'sha256:synthetic-2' && ++latestCalls === 2) {
				throw new Error('synthetic failure');
			}
			return { bundleDigest: digest, bundle: bundleFor(digest) };
		});
		const mounted = await mountDetails({ bundle });
		await fireEvent.click(screen.getByRole('button', { name: 'History' }));
		await fireEvent.click(element<HTMLInputElement>('[data-workflow-revision="1"]'));
		await waitFor(() =>
			expect(screen.getByRole('button', { name: 'Run this earlier save' })).toHaveProperty(
				'disabled',
				false,
			),
		);
		await fireEvent.click(screen.getByRole('button', { name: /Restore this save/ }));
		await waitFor(() =>
			expect(document.querySelector('[data-workflow-restore-confirm]')?.textContent).toContain(
				'The source comparison is unavailable.',
			),
		);
		expect(screen.getByRole('button', { name: 'Restore into draft' })).toHaveProperty(
			'disabled',
			true,
		);
		await fireEvent.click(screen.getByRole('button', { name: 'Retry' }));
		await waitFor(() =>
			expect(screen.getByRole('button', { name: 'Restore into draft' })).toHaveProperty(
				'disabled',
				false,
			),
		);
		await fireEvent.click(screen.getByRole('button', { name: 'Restore into draft' }));
		expect(mounted.onrestore).toHaveBeenCalledWith(
			expect.objectContaining({ revision: save(1) }),
			save(2),
		);
	});

	it('blocks running, scheduling and triggers for invalid saves while keeping editing', async () => {
		const mounted = await mountDetails(
			{
				validate: async () =>
					validation([{ severity: 'error', code: 'synthetic', message: 'Synthetic error' }]),
			},
			false,
		);
		await waitFor(() =>
			expect(document.querySelector('[data-workflow-revision-status]')?.textContent).toContain(
				'This save has errors and cannot be run.',
			),
		);
		expect(screen.getByRole('button', { name: 'Run latest save' })).toHaveProperty(
			'disabled',
			true,
		);
		expect(screen.getByRole('button', { name: 'Schedule this save' })).toHaveProperty(
			'disabled',
			true,
		);
		expect(screen.getByRole('button', { name: 'Pull request trigger' })).toHaveProperty(
			'disabled',
			true,
		);
		expect(screen.getByRole('button', { name: 'Edit latest save' })).toHaveProperty(
			'disabled',
			false,
		);
		await fireEvent.click(screen.getByRole('button', { name: 'Edit latest save' }));
		expect(mounted.onopendraft).toHaveBeenCalledWith(
			expect.objectContaining({ revision: save(2) }),
			false,
		);
	});

	it('disables actions while a save is preparing', async () => {
		const reply = Promise.withResolvers<WorkflowBundleResponse>();
		const definitionApi = api({
			bundle: (digest) =>
				digest === 'sha256:synthetic-2'
					? reply.promise
					: Promise.resolve({ bundleDigest: digest, bundle: bundleFor(digest) }),
		});
		const browser = new WorkflowDefinitionBrowser(definitionApi);
		const props = {
			api: definitionApi,
			browser,
			onopendraft: vi.fn(),
			onstart: vi.fn(),
			onrestore: vi.fn(),
			onclose: vi.fn(),
		};
		const loading = browser.selectDefinition(DEFINITION_ID);
		render(WorkflowDefinitionDetails, props);
		await loading;
		expect(await screen.findByRole('button', { name: 'Run save' })).toHaveProperty(
			'disabled',
			true,
		);
		expect(screen.getByRole('button', { name: 'Edit latest save' })).toHaveProperty(
			'disabled',
			true,
		);
		expect(document.querySelector('[data-workflow-revision-status]')?.textContent).toContain(
			'Loading workflow',
		);
		reply.resolve({
			bundleDigest: 'sha256:synthetic-2',
			bundle: bundleFor('sha256:synthetic-2'),
		});
		await waitFor(() =>
			expect(screen.getByRole('button', { name: 'Run latest save' })).toHaveProperty(
				'disabled',
				false,
			),
		);
	});

	it('pages older saves without changing the selected save', async () => {
		const head = save(3);
		const second = save(2);
		const first = save(1);
		const detail = vi.fn(async (_id: string, cursor: string | undefined) =>
			cursor === 'cursor-1'
				? { definition: head, revisions: [second, first] }
				: { definition: head, revisions: [head, second], nextCursor: 'cursor-1' },
		);
		const mounted = await mountDetails({ detail });
		await fireEvent.click(screen.getByRole('button', { name: 'History' }));
		expect(document.querySelectorAll('[data-workflow-revision]')).toHaveLength(1);
		await fireEvent.click(element<HTMLInputElement>('[data-workflow-revision="2"]'));
		await waitFor(() =>
			expect(screen.getByRole('button', { name: 'Run this earlier save' })).toHaveProperty(
				'disabled',
				false,
			),
		);
		await fireEvent.click(screen.getByRole('button', { name: 'Load more' }));
		await waitFor(() =>
			expect(document.querySelectorAll('[data-workflow-revision]')).toHaveLength(2),
		);
		expect(element<HTMLInputElement>('[data-workflow-revision="2"]').checked).toBe(true);
		expect(element<HTMLInputElement>('[data-workflow-revision="1"]').checked).toBe(false);
		expect(document.querySelector('[data-workflow-revision-status]')?.textContent).toContain(
			'Synthetic choice is ready.',
		);
		expect(screen.queryByRole('button', { name: 'Load more' })).toBeNull();
		expect(detail).toHaveBeenLastCalledWith(DEFINITION_ID, 'cursor-1', expect.any(AbortSignal));
		expect(mounted.browser.selectedRevision).toEqual(second);
	});

	it('keeps saves with identical source digests distinct by revision', async () => {
		const head = save(2, 'Synthetic choice', 'sha256:same');
		const older = save(1, 'Synthetic choice', 'sha256:same');
		const mounted = await mountDetails({
			detail: async () => ({ definition: head, revisions: [head, older] }),
		});
		await fireEvent.click(screen.getByRole('button', { name: 'History' }));
		const olderRadio = element<HTMLInputElement>('[data-workflow-revision="1"]');
		expect(olderRadio.value).toBe('definition-synthetic:1:sha256:same');
		expect(element<HTMLInputElement>('[data-workflow-latest-save]').value).toBe(
			'definition-synthetic:2:sha256:same',
		);
		expect(olderRadio.closest('label')?.textContent).toContain('1 save earlier');
		await fireEvent.click(olderRadio);
		await waitFor(() =>
			expect(screen.getByRole('button', { name: 'Run this earlier save' })).toHaveProperty(
				'disabled',
				false,
			),
		);
		await fireEvent.click(screen.getByRole('button', { name: 'Run this earlier save' }));
		expect(mounted.onstart).toHaveBeenCalledWith(
			expect.objectContaining({ revision: older }),
			true,
		);
	});

	it('clears the browser selection when the detail closes', async () => {
		const mounted = await mountDetails();
		expect(mounted.browser.selectedDefinitionId).toBe(DEFINITION_ID);
		mounted.view.unmount();
		expect(mounted.browser.selectedDefinitionId).toBeNull();
		expect(mounted.browser.selectedRevision).toBeNull();
	});
});
