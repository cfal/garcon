import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/svelte';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { tick } from 'svelte';
import { getExecutors, getLocalSettings } from '$lib/context';
import type { MinuteClockStore } from '$lib/stores/minute-clock.svelte.js';
import { createLocalSettingsStore } from '$lib/stores/local-settings.svelte.js';
import { createGitPatchIndex, getGitSplitPatchIndex } from '$lib/git/review/git-patch-index.js';
import { gitReviewWorker } from '$lib/git/review/git-review-worker-client.js';
import { installGitVirtualDiffTestLayout } from '$lib/components/git/__tests__/git-virtual-diff-test-layout.js';
import PullRequestsPanel from '../PullRequestsPanel.svelte';
import {
	PullRequestsStore,
	type PullRequestBrowserApi,
} from '$lib/git/pull-requests/pull-requests-store.svelte.js';
import type { PullRequestConnection } from '$shared/pull-request-browser';
import type { PullRequestSummary } from '$shared/gh';
import type { PullRequestDetail } from '$lib/api/pull-requests';
import { ExecutorsStore } from '$lib/executors/executors-store.svelte.js';

const controllers: PullRequestsStore[] = [];
afterEach(() => {
	cleanup();
	for (const controller of controllers.splice(0)) controller.dispose();
});

vi.mock('$lib/context', async (importOriginal) => ({
	...(await importOriginal<typeof import('$lib/context')>()),
	getExecutors: vi.fn(),
	getLocalSettings: vi.fn(),
	getMinuteClock: () =>
		({ currentTime: new Date('2026-01-01T00:00:00Z') }) satisfies Pick<
			MinuteClockStore,
			'currentTime'
		>,
}));

const HEAD = 'a'.repeat(40);
const REMOTE = '11111111-1111-4111-8111-111111111111';

function pull(number: number, overrides: Partial<PullRequestSummary>): PullRequestSummary {
	return {
		number,
		title: `Change ${number}`,
		state: 'open',
		isDraft: false,
		author: 'author',
		headRefName: 'feature',
		baseRefName: 'main',
		additions: 3,
		deletions: 1,
		changedFiles: 1,
		createdAt: '2026-01-01T00:00:00Z',
		updatedAt: '2026-01-01T00:00:00Z',
		url: `https://github.com/acme/app/pull/${number}`,
		reviewDecision: null,
		checksState: 'passing',
		headRefOid: HEAD,
		isCrossRepository: false,
		authorAssociation: 'member',
		authorIsBot: false,
		authoredByViewer: false,
		labels: [],
		reviewRequest: null,
		...overrides,
	};
}

const connection: PullRequestConnection = {
	id: 'repo',
	executorId: 'local',
	projectPath: '/work/app',
	repository: { host: 'github.com', nameWithOwner: 'acme/app' },
	url: 'https://github.com/acme/app',
	viewerLogin: 'viewer',
	updatedAt: '2026-01-01T00:00:00Z',
	scan: { status: 'ok', scannedAt: '2026-01-01T00:00:00Z', message: null },
};

const snapshot = {
	connections: [connection],
	pulls: [pull(7, { reviewRequest: 'me' }), pull(8, { authoredByViewer: true, isDraft: true })],
};

function setup(
	options: { getDetail?: PullRequestBrowserApi['detail']; snapshot?: typeof snapshot } = {},
) {
	let current = structuredClone(options.snapshot ?? snapshot);
	const getDetail = vi.fn(options.getDetail ?? (() => new Promise<never>(() => {})));
	const api = {
		connections: vi.fn(async () => ({ connections: current.connections })),
		connect: vi.fn<PullRequestBrowserApi['connect']>(),
		list: vi.fn(async (id: string) => ({
			connection: current.connections.find((connection) => connection.id === id)!,
			pulls: current.pulls,
		})),
		detail: getDetail,
		scan: vi.fn<PullRequestBrowserApi['scan']>(async () => ({ accepted: true })),
	} satisfies PullRequestBrowserApi;
	const controller = new PullRequestsStore({ api });
	controllers.push(controller);
	const executors = new ExecutorsStore();
	executors.applySnapshot([
		...executors.executors,
		{
			...executors.executors[0],
			id: REMOTE,
			label: 'Remote',
			kind: 'remote',
			bulk: { availability: 'ready', lastError: null },
			direction: 'controller-connects',
		},
	]);
	vi.mocked(getExecutors).mockReturnValue(executors);
	controller.setPresentationVisible(true);
	render(PullRequestsPanel, { controller });
	async function refresh(next: typeof snapshot): Promise<void> {
		current = next;
		await controller.refresh();
	}
	return { api, controller, getDetail, executors, refresh };
}

describe('PullRequestsPanel', () => {
	describe('detail refresh lifecycle', () => {
		let settings: ReturnType<typeof createLocalSettingsStore>;
		beforeEach(() => {
			installGitVirtualDiffTestLayout({ viewportHeight: 400, width: 800 });
			settings = createLocalSettingsStore();
			vi.mocked(getLocalSettings).mockReturnValue(settings);
			vi.spyOn(gitReviewWorker, 'run').mockImplementation(async (input) => {
				if (input.kind === 'highlight')
					return {
						kind: 'highlight',
						attempt: { status: 'plain', reason: 'unsupported-language' },
					};
				const index = createGitPatchIndex(input.patch, input.renderedRowCount);
				return {
					kind: 'index',
					index: index.toData(),
					split: getGitSplitPatchIndex(index).toData(),
				};
			});
		});
		afterEach(() => {
			cleanup();
			settings.destroy();
			vi.restoreAllMocks();
		});

		function diffDetail(): PullRequestDetail {
			const patch = `@@ -0,0 +1,3000 @@\n${Array.from({ length: 3000 }, (_, i) => `+const synthetic${i} = true;`).join('\n')}\n`;
			const file = {
				path: 'synthetic.ts',
				category: 'normal' as const,
				isGenerated: false,
				isBinary: false,
				isTooLarge: false,
				bodyFingerprint: 'synthetic',
				bodyState: 'unloaded' as const,
				estimatedRows: 3001,
				indexStatus: 'M' as const,
				workTreeStatus: ' ' as const,
				additions: 3000,
				deletions: 0,
			};
			return {
				...snapshot.pulls[0],
				reviewId: 'synthetic:review',
				documentId: 'revision:1',
				body: '',
				mergeable: 'mergeable',
				checks: [],
				threads: [],
				files: [file],
				fileBodies: {
					[file.path]: {
						...file,
						bodyState: 'loaded',
						patch,
						patchBytes: patch.length,
						renderedRowCount: 3001,
					},
				},
			};
		}

		it('clears Viewed and collapsed marks when the accepted head changes', async () => {
			const first = diffDetail();
			const getDetail = vi
				.fn<() => Promise<PullRequestDetail>>()
				.mockResolvedValueOnce(first)
				.mockResolvedValue({ ...first, headRefOid: 'b'.repeat(40), documentId: 'revision:b' });
			const { controller, refresh } = setup({ getDetail });
			await fireEvent.click((await screen.findAllByText('Change 7'))[0]);
			await fireEvent.click(screen.getByRole('tab', { name: /Changes/ }));
			await fireEvent.click(await screen.findByRole('button', { name: 'Viewed' }));
			await refresh(refreshedSnapshot({ headRefOid: 'b'.repeat(40) }));
			await waitFor(() => expect(controller.detail?.headRefOid).toBe('b'.repeat(40)));
			expect(screen.getByRole('button', { name: 'Viewed' }).getAttribute('aria-pressed')).toBe(
				'false',
			);
			expect(
				screen.getByRole('button', { name: /synthetic.ts/ }).getAttribute('aria-expanded'),
			).toBe('true');
		});

		function refreshedSnapshot(metadata: Partial<PullRequestSummary>): typeof snapshot {
			return {
				...snapshot,
				pulls: [{ ...snapshot.pulls[0], ...metadata }],
			};
		}

		it.each(['head', 'executor', 'project', 'repository', 'host'])(
			'discards mounted detail and fences a pending metadata reply when %s changes',
			async (change) => {
				const original = diffDetail();
				const stale = Promise.withResolvers<PullRequestDetail>();
				const replacement = Promise.withResolvers<PullRequestDetail>();
				const getDetail = vi
					.fn<PullRequestBrowserApi['detail']>()
					.mockResolvedValueOnce(original)
					.mockReturnValueOnce(stale.promise)
					.mockReturnValue(replacement.promise);
				const { controller, refresh } = setup({ getDetail });
				await fireEvent.click((await screen.findAllByText('Change 7'))[0]);
				await fireEvent.click(screen.getByRole('tab', { name: /Changes/ }));
				await waitFor(() =>
					expect(document.querySelector('[data-git-diff-review-row]')).not.toBeNull(),
				);
				const refreshed = refreshedSnapshot({ updatedAt: '2026-01-02T00:00:00Z' });
				await refresh(refreshed);
				await waitFor(() => expect(getDetail).toHaveBeenCalledTimes(2));
				const changed = structuredClone(refreshed);
				if (change === 'head') changed.pulls[0].headRefOid = 'b'.repeat(40);
				if (change === 'executor')
					changed.connections[0].executorId = '11111111-1111-4111-8111-111111111111';
				if (change === 'project') changed.connections[0].projectPath = '/other/app';
				if (change === 'repository') {
					changed.connections[0].repository.nameWithOwner = 'acme/other';
					changed.connections[0].url = 'https://github.com/acme/other';
				}
				if (change === 'host') changed.connections[0].repository.host = 'git.example.invalid';
				await refresh(changed);
				await waitFor(() => expect(getDetail).toHaveBeenCalledTimes(3));
				await tick();
				expect(controller.detail).toBeNull();
				expect(document.querySelector('[data-git-virtual-diff-root]')).toBeNull();
				expect(getDetail.mock.calls[1][2]?.signal?.aborted).toBe(true);
				stale.resolve(original);
				await tick();
				expect(controller.detail).toBeNull();
				replacement.resolve({
					...original,
					documentId: 'replacement',
					headRefOid: changed.pulls[0].headRefOid,
				});
				await waitFor(() => expect(controller.detail?.documentId).toBe('replacement'));
				controller.dispose();
			},
		);

		it.each([
			{ updatedAt: '2026-01-02T00:00:00Z' },
			{ checksState: 'failing' as const },
			{ reviewDecision: 'approved' as const },
		])(
			'retains mounted deep rows and progress through an inbox metadata refresh: %j',
			async (metadata) => {
				const original = diffDetail();
				const replacement = Promise.withResolvers<PullRequestDetail>();
				const failedRefresh = Promise.withResolvers<PullRequestDetail>();
				const getDetail = vi
					.fn<() => Promise<PullRequestDetail>>()
					.mockResolvedValueOnce(original)
					.mockReturnValueOnce(replacement.promise)
					.mockReturnValue(failedRefresh.promise);
				const { controller, refresh } = setup({ getDetail });
				await fireEvent.click((await screen.findAllByText('Change 7'))[0]);
				await fireEvent.click(screen.getByRole('tab', { name: /Changes/ }));
				await waitFor(() =>
					expect(document.querySelector('[data-git-diff-review-row]')).not.toBeNull(),
				);
				await fireEvent.click(screen.getByRole('button', { name: 'Viewed' }));
				await fireEvent.click(screen.getByRole('button', { name: /synthetic.ts/ }));
				const viewport = document.querySelector<HTMLElement>('[data-git-virtual-diff-root]')!;
				viewport.scrollTop = 20000;
				await fireEvent.scroll(viewport);
				await waitFor(() =>
					expect(
						Number(document.querySelector<HTMLElement>('[data-git-virtual-row]')?.dataset.index),
					).toBeGreaterThan(500),
				);
				const row = document.querySelector('[data-git-diff-review-row]');
				const text = row?.textContent;
				const indexCalls = () =>
					vi.mocked(gitReviewWorker.run).mock.calls.filter(([input]) => input.kind === 'index')
						.length;
				expect(indexCalls()).toBe(1);
				await refresh(refreshedSnapshot(metadata));
				await waitFor(() => expect(getDetail).toHaveBeenCalledTimes(2));
				await tick();
				expect(document.querySelector('[data-git-virtual-diff-root]')).toBe(viewport);
				expect(document.querySelector('[data-git-diff-review-row]')).toBe(row);
				expect(viewport.scrollTop).toBe(20000);
				replacement.resolve({
					...structuredClone(original),
					...metadata,
					documentId: 'revision:2',
				});
				await waitFor(() => expect(controller.isDetailLoading).toBe(false));
				expect(document.querySelector('[data-git-diff-review-row]')).toBe(row);
				expect(row?.textContent).toBe(text);
				expect(viewport.scrollTop).toBe(20000);
				expect(indexCalls()).toBe(1);
				await refresh(refreshedSnapshot({ ...metadata, updatedAt: '2026-01-03T00:00:00Z' }));
				await waitFor(() => expect(getDetail).toHaveBeenCalledTimes(3));
				await tick();
				expect(document.querySelector('[data-git-diff-review-row]')).toBe(row);
				failedRefresh.reject(new Error('Metadata refresh unavailable.'));
				await screen.findByText('Metadata refresh unavailable.');
				expect(controller.detailError).toBe('Metadata refresh unavailable.');

				expect(document.querySelector('[data-git-virtual-diff-root]')).toBe(viewport);
				expect(document.querySelector('[data-git-diff-review-row]')).toBe(row);
				expect(row?.textContent).toBe(text);
				expect(viewport.scrollTop).toBe(20000);
				expect(indexCalls()).toBe(1);
				getDetail.mockResolvedValueOnce({ ...structuredClone(original), documentId: 'revision:4' });
				await fireEvent.click(screen.getByRole('button', { name: 'Retry' }));
				await waitFor(() => expect(getDetail).toHaveBeenCalledTimes(4));
				await waitFor(() => expect(controller.isDetailLoading).toBe(false));
				expect(screen.queryByText('Metadata refresh unavailable.')).toBeNull();
				expect(document.querySelector('[data-git-diff-review-row]')).toBe(row);
				expect(viewport.scrollTop).toBe(20000);
				expect(indexCalls()).toBe(1);
				viewport.scrollTop = 0;
				await fireEvent.scroll(viewport);
				await waitFor(() =>
					expect(screen.getByRole('button', { name: 'Viewed' }).getAttribute('aria-pressed')).toBe(
						'true',
					),
				);
				expect(
					screen.getByRole('button', { name: /synthetic.ts/ }).getAttribute('aria-expanded'),
				).toBe('true');
				controller.dispose();
			},
		);

		it('fences a head replacement learned from live detail before the inbox changes', async () => {
			const original = diffDetail();
			const replacement = Promise.withResolvers<PullRequestDetail>();
			const catchUp = Promise.withResolvers<PullRequestDetail>();
			const oldIndex = Promise.withResolvers<Awaited<ReturnType<typeof gitReviewWorker.run>>>();
			const newIndex = Promise.withResolvers<Awaited<ReturnType<typeof gitReviewWorker.run>>>();
			vi.mocked(gitReviewWorker.run)
				.mockReturnValueOnce(oldIndex.promise)
				.mockReturnValueOnce(newIndex.promise);
			const getDetail = vi
				.fn<() => Promise<PullRequestDetail>>()
				.mockResolvedValueOnce(original)
				.mockReturnValueOnce(replacement.promise)
				.mockReturnValue(catchUp.promise);
			const { controller, refresh } = setup({ getDetail });
			await fireEvent.click((await screen.findAllByText('Change 7'))[0]);
			await fireEvent.click(screen.getByRole('tab', { name: /Changes/ }));
			await waitFor(() => expect(gitReviewWorker.run).toHaveBeenCalledOnce());
			const oldSignal = vi.mocked(gitReviewWorker.run).mock.calls[0][1];
			const detailRefresh = controller.loadDetail(true);
			replacement.resolve({
				...structuredClone(original),
				headRefOid: 'b'.repeat(40),
				documentId: 'revision:head-b',
			});
			await detailRefresh;
			await tick();
			expect(controller.selectedEntry?.pull.headRefOid).toBe(HEAD);
			expect(oldSignal?.aborted).toBe(true);
			await waitFor(() => expect(gitReviewWorker.run).toHaveBeenCalledTimes(2));
			const newSignal = vi.mocked(gitReviewWorker.run).mock.calls[1][1];
			const viewport = document.querySelector<HTMLElement>('[data-git-virtual-diff-root]')!;
			await refresh(refreshedSnapshot({ headRefOid: 'b'.repeat(40) }));
			await waitFor(() => expect(getDetail).toHaveBeenCalledTimes(3));
			await tick();
			expect(newSignal?.aborted).toBe(false);
			expect(document.querySelector('[data-git-virtual-diff-root]')).toBe(viewport);
			const index = createGitPatchIndex(original.fileBodies['synthetic.ts'].patch!, 3001);
			const output = {
				kind: 'index' as const,
				index: index.toData(),
				split: getGitSplitPatchIndex(index).toData(),
			};
			oldIndex.resolve(output);
			await tick();
			expect(document.querySelector('[data-git-diff-review-row]')).toBeNull();
			newIndex.resolve(output);
			await waitFor(() =>
				expect(document.querySelector('[data-git-diff-review-row]')).not.toBeNull(),
			);
			expect(
				document.querySelector('[data-git-virtual-row]')?.getAttribute('data-git-virtual-row-id'),
			).toContain('revision:head-b');
			await fireEvent.click(screen.getByRole('button', { name: 'Viewed' }));
			await fireEvent.click(screen.getByRole('button', { name: /synthetic.ts/ }));
			viewport.scrollTop = 20000;
			await fireEvent.scroll(viewport);
			await waitFor(() =>
				expect(
					Number(document.querySelector<HTMLElement>('[data-git-virtual-row]')?.dataset.index),
				).toBeGreaterThan(500),
			);
			const row = document.querySelector('[data-git-diff-review-row]');
			catchUp.resolve({
				...structuredClone(original),
				headRefOid: 'b'.repeat(40),
				documentId: 'revision:catch-up',
			});
			await waitFor(() => expect(controller.isDetailLoading).toBe(false));
			expect(document.querySelector('[data-git-diff-review-row]')).toBe(row);
			expect(viewport.scrollTop).toBe(20000);
			expect(
				vi.mocked(gitReviewWorker.run).mock.calls.filter(([input]) => input.kind === 'index'),
			).toHaveLength(2);
			viewport.scrollTop = 0;
			await fireEvent.scroll(viewport);
			await waitFor(() =>
				expect(screen.getByRole('button', { name: 'Viewed' }).getAttribute('aria-pressed')).toBe(
					'true',
				),
			);
			controller.dispose();
		});

		it.each(['succeeds', 'fails'])(
			'does not cancel pending indexing when inbox metadata refresh %s',
			async (outcome) => {
				const original = diffDetail();
				const replacement = Promise.withResolvers<PullRequestDetail>();
				const pendingIndex =
					Promise.withResolvers<Awaited<ReturnType<typeof gitReviewWorker.run>>>();
				vi.mocked(gitReviewWorker.run).mockReturnValueOnce(pendingIndex.promise);
				const getDetail = vi
					.fn<() => Promise<PullRequestDetail>>()
					.mockResolvedValueOnce(original)
					.mockReturnValue(replacement.promise);
				const { controller, refresh } = setup({ getDetail });
				await fireEvent.click((await screen.findAllByText('Change 7'))[0]);
				await fireEvent.click(screen.getByRole('tab', { name: /Changes/ }));
				await waitFor(() => expect(gitReviewWorker.run).toHaveBeenCalledOnce());
				const signal = vi.mocked(gitReviewWorker.run).mock.calls[0][1];
				const displayedDetail = controller.detail;
				await refresh(refreshedSnapshot({ updatedAt: '2026-01-02T00:00:00Z' }));
				await waitFor(() => expect(getDetail).toHaveBeenCalledTimes(2));
				await tick();
				expect(signal?.aborted).toBe(false);
				if (outcome === 'succeeds')
					replacement.resolve({ ...structuredClone(original), documentId: 'revision:2' });
				else replacement.reject(new Error('Metadata refresh unavailable.'));
				await waitFor(() => expect(controller.isDetailLoading).toBe(false));
				if (outcome === 'fails') {
					expect(controller.detail).toBe(displayedDetail);
					expect(controller.detailError).toBe('Metadata refresh unavailable.');

					expect(screen.getByRole('alert').textContent).toContain('Metadata refresh unavailable.');
					expect(screen.getByRole('button', { name: 'Retry' })).not.toBeNull();
				}
				expect(signal?.aborted).toBe(false);
				const index = createGitPatchIndex(original.fileBodies['synthetic.ts'].patch!, 3001);
				pendingIndex.resolve({
					kind: 'index',
					index: index.toData(),
					split: getGitSplitPatchIndex(index).toData(),
				});
				await waitFor(() =>
					expect(document.querySelector('[data-git-diff-review-row]')).not.toBeNull(),
				);
				expect(
					vi.mocked(gitReviewWorker.run).mock.calls.filter(([input]) => input.kind === 'index'),
				).toHaveLength(1);
				controller.dispose();
			},
		);

		it.each(['initial', 'head', 'executor'])(
			'keeps detail empty when the %s load fails',
			async (change) => {
				const replacement = Promise.withResolvers<PullRequestDetail>();
				const getDetail = vi.fn<PullRequestBrowserApi['detail']>();
				if (change !== 'initial') getDetail.mockResolvedValueOnce(diffDetail());
				getDetail.mockReturnValue(replacement.promise);
				const { controller, refresh } = setup({ getDetail });
				await fireEvent.click((await screen.findAllByText('Change 7'))[0]);
				await fireEvent.click(screen.getByRole('tab', { name: /Changes/ }));
				if (change !== 'initial') {
					await waitFor(() =>
						expect(document.querySelector('[data-git-diff-review-row]')).not.toBeNull(),
					);
					const changed = structuredClone(refreshedSnapshot({}));
					if (change === 'head') changed.pulls[0].headRefOid = 'b'.repeat(40);
					else changed.connections[0].executorId = '11111111-1111-4111-8111-111111111111';
					await refresh(changed);
					await waitFor(() => expect(getDetail).toHaveBeenCalledTimes(2));
				}
				replacement.reject(new Error('Detail unavailable.'));
				await screen.findByText('Detail unavailable.');
				expect(controller.detail).toBeNull();
				expect(document.querySelector('[data-git-virtual-diff-root]')).toBeNull();

				controller.dispose();
			},
		);
	});
	it('distinguishes repository hosts and keeps compact navigation usable', async () => {
		const { controller } = setup({
			snapshot: {
				...snapshot,
				connections: [
					connection,
					{
						...connection,
						id: 'enterprise',
						repository: { ...connection.repository, host: 'git.example.invalid' },
					},
				],
			},
		});
		await screen.findByRole('option', { name: 'acme/app' });
		await screen.findByRole('option', { name: 'git.example.invalid/acme/app' });
		controller.repositoryFilter = 'repo';
		await fireEvent.click(await screen.findByRole('button', { name: /Change 7/ }));
		const title = await screen.findByRole('link', { name: 'Change 7' });
		expect(title.getAttribute('href')).toBe('https://github.com/acme/app/pull/7');
		expect(title.getAttribute('target')).toBe('_blank');
		expect(screen.queryByRole('tab', { name: 'Review' })).toBeNull();
		await fireEvent.click(screen.getByRole('button', { name: 'All pull requests' }));
		expect(screen.getByRole('textbox', { name: 'Search or paste a PR link' })).not.toBeNull();
	});

	it('connects an explicit remote checkout without sending review settings', async () => {
		const { api, executors, controller } = setup({ snapshot: { connections: [], pulls: [] } });
		const pending = Promise.withResolvers<{ connection: PullRequestConnection }>();
		api.connect.mockReturnValueOnce(pending.promise);
		await fireEvent.click(await screen.findByRole('button', { name: 'Connect repository' }));
		const select = screen.getByRole<HTMLSelectElement>('combobox', { name: 'Executor' });
		const path = screen.getByRole('textbox', { name: 'Absolute checkout path' });
		select.selectedIndex = 2;
		await fireEvent.change(select);
		await fireEvent.input(path, { target: { value: '/remote/app' } });
		executors.applySnapshot(
			executors.executors.map((executor) => ({
				...executor,
				enabled: executor.id !== REMOTE,
			})),
		);
		const dialog = within(await screen.findByRole('dialog', { name: 'Repositories' }));
		const submit = dialog.getByRole('button', { name: 'Connect repository' });
		expect(submit).toHaveProperty('disabled', true);
		expect(select).toHaveProperty('value', REMOTE);
		expect(api.connect).not.toHaveBeenCalled();
		executors.applySnapshot(
			executors.executors.map((executor) => ({ ...executor, enabled: true })),
		);
		await tick();
		expect(submit).toHaveProperty('disabled', false);
		await fireEvent.submit(submit.closest('form')!);
		expect(api.connect).toHaveBeenCalledExactlyOnceWith({
			executorId: REMOTE,
			projectPath: '/remote/app',
		});
		expect(screen.getByRole('button', { name: 'Saving...' })).toHaveProperty('disabled', true);
		const connected = {
			...connection,
			executorId: REMOTE,
			projectPath: '/remote/resolved',
			viewerLogin: 'resolved-login',
		};
		api.connections.mockResolvedValue({ connections: [connected] });
		api.list.mockResolvedValue({ connection: connected, pulls: snapshot.pulls });
		pending.resolve({ connection: connected });
		await screen.findByText('Remote · @resolved-login');
		expect(screen.getByText('/remote/resolved')).not.toBeNull();
		expect(screen.queryByRole('button', { name: 'Disconnect' })).toBeNull();
		expect(api.scan).not.toHaveBeenCalled();
		expect(controller.connections).toEqual([connected]);
	});

	it('waits for a scan result and retains the last good rows on a failure', async () => {
		const { api, controller, refresh } = setup();
		await screen.findByRole('button', { name: /Change 7/ });
		await fireEvent.click(screen.getByRole('button', { name: 'Repositories' }));
		await fireEvent.click(screen.getByRole('button', { name: 'Scan now' }));
		expect(api.scan).toHaveBeenCalledExactlyOnceWith({ connectionId: connection.id });
		expect(controller.isScanning).toBe(true);
		await waitFor(() => expect(controller.refreshing).toBe(false));
		await refresh({
			...snapshot,
			connections: [{ ...connection, scan: { ...connection.scan, status: 'pending' } }],
		});
		expect(controller.isScanning).toBe(true);
		api.list.mockRejectedValueOnce(new Error('List temporarily unavailable'));
		await refresh({
			...snapshot,
			connections: [
				{
					...connection,
					scan: {
						status: 'failed',
						scannedAt: connection.scan.scannedAt,
						message: 'Synthetic scan failure',
					},
				},
			],
		});
		await screen.findByText('Synthetic scan failure');
		expect(controller.isScanning).toBe(false);
		await fireEvent.click(screen.getByRole('button', { name: 'Close' }));
		expect(screen.getByRole('button', { name: /Change 7/ })).not.toBeNull();
		expect(screen.getByText(/Showing their last saved pull requests/)).not.toBeNull();
	});

	it("never labels a previous host's cached list as the replacement repository", async () => {
		const { api, controller, refresh } = setup();
		await screen.findByRole('button', { name: /Change 7/ });
		api.list.mockRejectedValueOnce(new Error('List unavailable'));
		await refresh({
			...snapshot,
			connections: [
				{ ...connection, repository: { ...connection.repository, host: 'git.example.invalid' } },
			],
		});
		expect(controller.entries).toEqual([]);
	});

	it('counts neutral and skipped checks separately', async () => {
		setup({
			getDetail: async () => ({
				...snapshot.pulls[0],
				documentId: 'document',
				reviewId: 'synthetic:review',
				body: 'Synthetic description',
				mergeable: 'mergeable',
				checks: [
					{ name: 'Advisory', state: 'neutral' },
					{ name: 'Optional', state: 'skipped' },
				],
				files: [],
				fileBodies: {},
				threads: [],
			}),
		});
		await fireEvent.click(await screen.findByRole('button', { name: /Change 7/ }));
		await screen.findByText('Synthetic description');
		await fireEvent.keyDown(screen.getByRole('tab', { name: 'Overview' }), { key: 'ArrowLeft' });
		await screen.findByText('1 neutral · 1 skipped');
	});
});
