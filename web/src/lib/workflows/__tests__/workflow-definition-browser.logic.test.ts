import { WORKFLOW_SEMANTICS } from '$shared/workflow-types';
import { describe, expect, it, vi } from 'vitest';
import type {
	WorkflowBundleResponse,
	WorkflowDefinition,
	WorkflowDefinitionResponse,
	WorkflowDefinitionsResponse,
	WorkflowSchema,
	WorkflowValidateResponse,
} from '$shared/workflow-types';
import {
	WorkflowDefinitionBrowser,
	type WorkflowDefinitionApi,
} from '../definitions/workflow-definition-browser.svelte.js';

function revision(definitionId: string, number: number): WorkflowDefinition {
	return {
		definitionId,
		name: `Synthetic ${definitionId}`,
		revision: number,
		bundleDigest: `sha256:${definitionId}-${number}`,
	};
}

function bundleFor(digest: string): WorkflowBundleResponse {
	return {
		bundleDigest: digest,
		bundle: {
			semanticsVersion: WORKFLOW_SEMANTICS,
			entry: 'main.py',
			files: { 'main.py': `# ${digest}` },
		},
	};
}

function validation(inputs: WorkflowSchema): WorkflowValidateResponse {
	return {
		draftRevision: 0,
		bundleDigest: 'sha256:any',
		program: { name: 'Synthetic', inputs, actions: [] },
		diagnostics: [],
	};
}

async function flush(): Promise<void> {
	for (let turn = 0; turn < 20; turn += 1) await Promise.resolve();
}

function api(overrides: Partial<WorkflowDefinitionApi> = {}): WorkflowDefinitionApi {
	return {
		list: async () => ({ definitions: [revision('a', 2), revision('b', 1)] }),
		detail: async (id) => ({
			definition: revision(id, 2),
			revisions: [revision(id, 2), revision(id, 1)],
		}),
		bundle: async (digest) => bundleFor(digest),
		validate: async () => validation({ topic: 'text' }),
		...overrides,
	};
}

describe('workflow definition browser', () => {
	it('lists revisions and prepares the exact selected revision rather than the head', async () => {
		const bundle = vi.fn(async (digest: string) => bundleFor(digest));
		const browser = new WorkflowDefinitionBrowser(api({ bundle }));
		await browser.loadDefinitions();
		await browser.selectDefinition('a');
		expect(browser.revisions.map((entry) => entry.revision)).toEqual([2, 1]);
		expect(bundle).toHaveBeenCalledWith('sha256:a-2', expect.any(AbortSignal));
		await browser.selectRevision(browser.revisions[1]);
		expect(browser.ready).toBe(true);
		expect(browser.prepared?.revision).toEqual(revision('a', 1));
		expect(bundle).toHaveBeenCalledWith('sha256:a-1', expect.any(AbortSignal));
		expect(browser.prepared?.program?.inputs).toEqual({ topic: 'text' });
	});

	it('auto-selects and prepares the head on the first detail response', async () => {
		const bundle = vi.fn(async (digest: string) => bundleFor(digest));
		const validate = vi.fn(async () => validation({ topic: 'text' }));
		const browser = new WorkflowDefinitionBrowser(api({ bundle, validate }));
		await browser.selectDefinition('a');
		expect(browser.selectedRevision).toEqual(revision('a', 2));
		expect(browser.preparing).toBe(true);
		await flush();
		expect(browser.ready).toBe(true);
		expect(browser.selectedDefinition).toEqual(revision('a', 2));
		expect(browser.prepared?.revision).toEqual(revision('a', 2));
		expect(bundle).toHaveBeenCalledTimes(1);
		expect(bundle).toHaveBeenCalledWith('sha256:a-2', expect.any(AbortSignal));
		expect(validate).toHaveBeenCalledWith(
			expect.objectContaining({ draftRevision: 2 }),
			expect.any(AbortSignal),
		);
	});

	it('loads definition metadata without preparing the head when preparation is deferred', async () => {
		const bundle = vi.fn(async (digest: string) => bundleFor(digest));
		const browser = new WorkflowDefinitionBrowser(api({ bundle }));
		await browser.selectDefinition('a', { prepareHead: false });
		await flush();
		expect(browser.revisions.map((entry) => entry.revision)).toEqual([2, 1]);
		expect(browser.selectedDefinition).toEqual(revision('a', 2));
		expect(browser.selectedRevision).toBeNull();
		expect(browser.prepared).toBeNull();
		expect(browser.preparing).toBe(false);
		expect(bundle).not.toHaveBeenCalled();
		await browser.selectRevision(browser.revisions[1]!);
		expect(bundle).toHaveBeenCalledTimes(1);
		expect(bundle).toHaveBeenCalledWith('sha256:a-1', expect.any(AbortSignal));
		expect(browser.prepared?.revision).toEqual(revision('a', 1));
		expect(browser.ready).toBe(true);
	});

	it('exposes the latest head from detail and refreshed catalog without losing selection', async () => {
		const list = vi.fn(async () => ({ definitions: [revision('a', 1), revision('b', 1)] }));
		const browser = new WorkflowDefinitionBrowser(api({ list }));
		await browser.loadDefinitions();
		expect(browser.selectedDefinition).toBeNull();
		await browser.selectDefinition('a');
		await flush();
		expect(browser.selectedDefinition).toEqual(revision('a', 2));
		expect(browser.definitions.find((entry) => entry.definitionId === 'a')).toEqual(
			revision('a', 2),
		);
		expect(browser.ready).toBe(true);
		list.mockResolvedValueOnce({ definitions: [revision('a', 3), revision('b', 1)] });
		await browser.loadDefinitions();
		expect(browser.selectedDefinition).toEqual(revision('a', 3));
		expect(browser.selectedRevision).toEqual(revision('a', 2));
		expect(browser.prepared?.revision).toEqual(revision('a', 2));
		browser.clearSelection();
		expect(browser.selectedDefinition).toBeNull();
	});

	it('exposes ready only for the exact selected definition, revision and digest', async () => {
		const replies = new Map<string, PromiseWithResolvers<WorkflowBundleResponse>>();
		const browser = new WorkflowDefinitionBrowser(
			api({
				bundle: (digest) => {
					const reply = Promise.withResolvers<WorkflowBundleResponse>();
					replies.set(digest, reply);
					return reply.promise;
				},
			}),
		);
		await browser.selectDefinition('a');
		const alternate = { ...revision('a', 2), bundleDigest: 'sha256:a-2-alternate' };
		const selecting = browser.selectRevision(alternate);
		expect(browser.ready).toBe(false);
		expect(browser.selectedRevision).toEqual(alternate);
		replies.get('sha256:a-2')!.resolve(bundleFor('sha256:a-2'));
		await flush();
		expect(browser.prepared).toBeNull();
		expect(browser.ready).toBe(false);
		expect(browser.preparing).toBe(true);
		replies.get('sha256:a-2-alternate')!.resolve(bundleFor('sha256:a-2-alternate'));
		await selecting;
		expect(browser.ready).toBe(true);
		expect(browser.prepared?.revision).toEqual(alternate);
		browser.selectedRevision = { ...alternate, bundleDigest: 'sha256:different' };
		expect(browser.ready).toBe(false);
		browser.selectedRevision = revision('b', 2);
		expect(browser.ready).toBe(false);
	});

	it('keeps an explicit revision selection made while detail is loading', async () => {
		const detailReply = Promise.withResolvers<WorkflowDefinitionResponse>();
		const browser = new WorkflowDefinitionBrowser(api({ detail: () => detailReply.promise }));
		const loading = browser.selectDefinition('a');
		const explicit = revision('a', 1);
		const preparing = browser.selectRevision(explicit);
		detailReply.resolve({
			definition: revision('a', 2),
			revisions: [revision('a', 2), revision('a', 1)],
		});
		await Promise.all([loading, preparing]);
		await flush();
		expect(browser.selectedRevision).toEqual(explicit);
		expect(browser.prepared?.revision).toEqual(explicit);
		expect(browser.ready).toBe(true);
	});

	it('ignores a late revision list from a previously selected definition', async () => {
		const pending = new Map<string, PromiseWithResolvers<WorkflowDefinitionResponse>>();
		const browser = new WorkflowDefinitionBrowser(
			api({
				detail: (id) => {
					const reply = Promise.withResolvers<WorkflowDefinitionResponse>();
					pending.set(id, reply);
					return reply.promise;
				},
			}),
		);
		const first = browser.selectDefinition('a');
		const second = browser.selectDefinition('b');
		pending.get('b')!.resolve({ definition: revision('b', 1), revisions: [revision('b', 1)] });
		await second;
		pending
			.get('a')!
			.resolve({ definition: revision('a', 2), revisions: [revision('a', 2), revision('a', 1)] });
		await first;
		await flush();
		expect(browser.selectedDefinitionId).toBe('b');
		expect(browser.revisions).toEqual([revision('b', 1)]);
		expect(browser.loadingRevisions).toBe(false);
		expect(browser.ready).toBe(true);
	});

	it('discards stale detail errors and late history pages', async () => {
		const pending = new Map<string, PromiseWithResolvers<WorkflowDefinitionResponse>>();
		const browser = new WorkflowDefinitionBrowser(
			api({
				detail: (id, cursor) => {
					const reply = Promise.withResolvers<WorkflowDefinitionResponse>();
					pending.set(`${id}:${cursor ?? 'head'}`, reply);
					return reply.promise;
				},
			}),
		);
		const first = browser.selectDefinition('a');
		const second = browser.selectDefinition('b');
		pending.get('a:head')!.reject(new Error('stale detail failure'));
		pending
			.get('b:head')!
			.resolve({ definition: revision('b', 2), revisions: [revision('b', 2)], nextCursor: 'c1' });
		await Promise.all([first, second]);
		await flush();
		expect(browser.error).toBeNull();
		expect(browser.selectedDefinitionId).toBe('b');
		expect(browser.revisions).toEqual([revision('b', 2)]);
		expect(browser.ready).toBe(true);
		const more = browser.loadMoreRevisions();
		expect(browser.loadingRevisions).toBe(true);
		const third = browser.selectDefinition('a');
		pending.get('a:head')!.resolve({ definition: revision('a', 2), revisions: [revision('a', 2)] });
		await third;
		pending.get('b:c1')!.resolve({ definition: revision('b', 2), revisions: [revision('b', 1)] });
		await more;
		await flush();
		expect(browser.selectedDefinitionId).toBe('a');
		expect(browser.revisions).toEqual([revision('a', 2)]);
		expect(browser.loadingRevisions).toBe(false);
		expect(browser.error).toBeNull();
		expect(browser.ready).toBe(true);
	});

	it('only prepares the most recently selected revision and blocks commands while preparing', async () => {
		const replies = new Map<string, PromiseWithResolvers<WorkflowBundleResponse>>();
		const browser = new WorkflowDefinitionBrowser(
			api({
				bundle: (digest) => {
					const reply = Promise.withResolvers<WorkflowBundleResponse>();
					replies.set(digest, reply);
					return reply.promise;
				},
			}),
		);
		await browser.selectDefinition('a');
		const one = browser.selectRevision(revision('a', 1));
		const two = browser.selectRevision(revision('a', 2));
		expect(browser.ready).toBe(false);
		replies.get('sha256:a-2')!.resolve(bundleFor('sha256:a-2'));
		await two;
		replies.get('sha256:a-1')!.resolve(bundleFor('sha256:a-1'));
		await one;
		expect(browser.prepared?.revision.revision).toBe(2);
		expect(browser.ready).toBe(true);
	});

	it('ignores validation that finishes after switching definitions and returning to the same definition', async () => {
		const replies: PromiseWithResolvers<WorkflowValidateResponse>[] = [];
		const signals: AbortSignal[] = [];
		const browser = new WorkflowDefinitionBrowser(
			api({
				validate: (_, signal) => {
					signals.push(signal);
					const reply = Promise.withResolvers<WorkflowValidateResponse>();
					replies.push(reply);
					return reply.promise;
				},
			}),
		);
		await browser.selectDefinition('a');
		await flush();
		expect(replies).toHaveLength(1);
		await browser.selectDefinition('b');
		await flush();
		expect(replies).toHaveLength(2);
		await browser.selectDefinition('a');
		await flush();
		expect(replies).toHaveLength(3);
		expect(signals[0].aborted).toBe(true);
		expect(signals[1].aborted).toBe(true);
		replies[0]!.resolve(validation({ topic: 'number' }));
		replies[1]!.resolve(validation({ topic: 'number' }));
		await flush();
		expect(browser.prepared).toBeNull();
		expect(browser.preparing).toBe(true);
		replies[2]!.resolve(validation({ topic: 'text' }));
		await flush();
		expect(browser.ready).toBe(true);
		expect(browser.prepared?.revision).toEqual(revision('a', 2));
		expect(browser.prepared?.program?.inputs).toEqual({ topic: 'text' });
	});

	it('ignores a stale preparation failure after selecting another revision', async () => {
		const bundles = new Map<string, PromiseWithResolvers<WorkflowBundleResponse>>();
		const browser = new WorkflowDefinitionBrowser(
			api({
				bundle: (digest) => {
					const reply = Promise.withResolvers<WorkflowBundleResponse>();
					bundles.set(digest, reply);
					return reply.promise;
				},
			}),
		);
		await browser.selectDefinition('a');
		const selecting = browser.selectRevision(revision('a', 1));
		bundles.get('sha256:a-2')!.reject(new Error('stale bundle failure'));
		await flush();
		expect(browser.error).toBeNull();
		expect(browser.preparing).toBe(true);
		bundles.get('sha256:a-1')!.resolve(bundleFor('sha256:a-1'));
		await selecting;
		expect(browser.error).toBeNull();
		expect(browser.ready).toBe(true);
		expect(browser.prepared?.revision).toEqual(revision('a', 1));
	});

	it('clears a prepared revision when another definition is selected', async () => {
		const browser = new WorkflowDefinitionBrowser(api());
		await browser.selectDefinition('a');
		await browser.selectRevision(revision('a', 1));
		expect(browser.ready).toBe(true);
		const switching = browser.selectDefinition('b');
		expect(browser.prepared).toBeNull();
		expect(browser.ready).toBe(false);
		await switching;
	});

	it('refuses a bundle that does not match the revision digest', async () => {
		const browser = new WorkflowDefinitionBrowser(
			api({ bundle: async () => bundleFor('sha256:other') }),
		);
		await browser.selectDefinition('a');
		await browser.selectRevision(revision('a', 1));
		expect(browser.prepared).toBeNull();
		expect(browser.error).toContain('does not match sha256:');
	});

	it('pages revisions without duplicates and without changing the selected revision', async () => {
		const detail = vi
			.fn<WorkflowDefinitionApi['detail']>()
			.mockResolvedValueOnce({
				definition: revision('a', 3),
				revisions: [revision('a', 3), revision('a', 2)],
				nextCursor: 'c1',
			})
			.mockResolvedValueOnce({
				definition: revision('a', 3),
				revisions: [revision('a', 2), revision('a', 1)],
			});
		const bundle = vi.fn(async (digest: string) => bundleFor(digest));
		const browser = new WorkflowDefinitionBrowser(api({ detail, bundle }));
		await browser.selectDefinition('a');
		await flush();
		expect(browser.ready).toBe(true);
		await browser.loadMoreRevisions();
		expect(detail).toHaveBeenLastCalledWith('a', 'c1', expect.any(AbortSignal));
		expect(browser.revisions.map((entry) => entry.revision)).toEqual([3, 2, 1]);
		expect(browser.revisionsCursor).toBeNull();
		expect(browser.selectedRevision).toEqual(revision('a', 3));
		expect(browser.prepared?.revision).toEqual(revision('a', 3));
		expect(browser.ready).toBe(true);
		expect(bundle).toHaveBeenCalledTimes(1);
	});

	it('clears selection while detail is loading and discards the late response', async () => {
		const detailReply = Promise.withResolvers<WorkflowDefinitionResponse>();
		const browser = new WorkflowDefinitionBrowser(api({ detail: () => detailReply.promise }));
		const loading = browser.selectDefinition('a');
		expect(browser.loadingRevisions).toBe(true);
		browser.clearSelection();
		expect(browser.selectedDefinitionId).toBeNull();
		expect(browser.loadingRevisions).toBe(false);
		detailReply.resolve({
			definition: revision('a', 2),
			revisions: [revision('a', 2), revision('a', 1)],
		});
		await loading;
		await flush();
		expect(browser.revisions).toEqual([]);
		expect(browser.revisionsCursor).toBeNull();
		expect(browser.selectedRevision).toBeNull();
		expect(browser.prepared).toBeNull();
		expect(browser.error).toBeNull();
	});

	it('clears selection while preparing and discards the late bundle', async () => {
		const bundles = new Map<string, PromiseWithResolvers<WorkflowBundleResponse>>();
		const browser = new WorkflowDefinitionBrowser(
			api({
				bundle: (digest) => {
					const reply = Promise.withResolvers<WorkflowBundleResponse>();
					bundles.set(digest, reply);
					return reply.promise;
				},
			}),
		);
		await browser.selectDefinition('a');
		await flush();
		expect(browser.preparing).toBe(true);
		expect(browser.selectedRevision).toEqual(revision('a', 2));
		browser.clearSelection();
		expect(browser.selectedDefinitionId).toBeNull();
		expect(browser.selectedDefinition).toBeNull();
		expect(browser.revisions).toEqual([]);
		expect(browser.revisionsCursor).toBeNull();
		expect(browser.selectedRevision).toBeNull();
		expect(browser.prepared).toBeNull();
		expect(browser.preparing).toBe(false);
		expect(browser.error).toBeNull();
		bundles.get('sha256:a-2')!.resolve(bundleFor('sha256:a-2'));
		await flush();
		expect(browser.prepared).toBeNull();
		expect(browser.ready).toBe(false);
		expect(browser.error).toBeNull();
	});

	it('loads a single definition page and appends older definitions by identity', async () => {
		const list = vi
			.fn<WorkflowDefinitionApi['list']>()
			.mockResolvedValueOnce({
				definitions: [revision('a', 2), revision('b', 1)],
				nextCursor: 'c1',
			})
			.mockResolvedValueOnce({ definitions: [revision('b', 1), revision('c', 1)] });
		const browser = new WorkflowDefinitionBrowser(api({ list }));
		await browser.loadDefinitions();
		expect(list).toHaveBeenCalledTimes(1);
		expect(browser.definitions.map((entry) => entry.definitionId)).toEqual(['a', 'b']);
		expect(browser.definitionsCursor).toBe('c1');
		await browser.loadDefinitions(true);
		expect(list).toHaveBeenLastCalledWith('c1', expect.any(AbortSignal));
		expect(browser.definitions.map((entry) => entry.definitionId)).toEqual(['a', 'b', 'c']);
		expect(browser.definitionsCursor).toBeNull();
	});

	it('aborts an in-flight list request when a first-page refresh starts', async () => {
		const first = Promise.withResolvers<WorkflowDefinitionsResponse>();
		const second = Promise.withResolvers<WorkflowDefinitionsResponse>();
		const signals: AbortSignal[] = [];
		const list = vi.fn<WorkflowDefinitionApi['list']>((_cursor, signal) => {
			signals.push(signal);
			return signals.length === 1 ? first.promise : second.promise;
		});
		const browser = new WorkflowDefinitionBrowser(api({ list }));
		const loadingFirst = browser.loadDefinitions();
		const loadingSecond = browser.loadDefinitions();
		expect(list).toHaveBeenCalledTimes(2);
		expect(signals[0].aborted).toBe(true);
		expect(browser.loadingDefinitions).toBe(true);
		second.resolve({ definitions: [revision('b', 2)] });
		await loadingSecond;
		first.resolve({ definitions: [revision('a', 1)] });
		await loadingFirst;
		await flush();
		expect(browser.definitions).toEqual([revision('b', 2)]);
		expect(browser.loadingDefinitions).toBe(false);
	});

	it('ignores overlapping history pages and refreshes past an in-flight page', async () => {
		const moreReply = Promise.withResolvers<WorkflowDefinitionsResponse>();
		const refreshReply = Promise.withResolvers<WorkflowDefinitionsResponse>();
		const signals: AbortSignal[] = [];
		const list = vi.fn<WorkflowDefinitionApi['list']>((cursor, signal) => {
			signals.push(signal);
			if (signals.length === 1) {
				return Promise.resolve({
					definitions: [revision('a', 2)],
					nextCursor: 'c1',
				});
			}
			if (cursor === 'c1') return moreReply.promise;
			return refreshReply.promise;
		});
		const browser = new WorkflowDefinitionBrowser(api({ list }));
		await browser.loadDefinitions();
		const more = browser.loadDefinitions(true);
		const duplicate = browser.loadDefinitions(true);
		expect(list).toHaveBeenCalledTimes(2);
		expect(signals[1].aborted).toBe(false);
		const refresh = browser.loadDefinitions(false);
		expect(signals[1].aborted).toBe(true);
		expect(list).toHaveBeenCalledTimes(3);
		expect(list).toHaveBeenLastCalledWith(undefined, expect.any(AbortSignal));
		moreReply.resolve({ definitions: [revision('a', 1)] });
		refreshReply.resolve({ definitions: [revision('a', 3)] });
		await Promise.all([more, duplicate, refresh]);
		await flush();
		expect(browser.definitions).toEqual([revision('a', 3)]);
		expect(browser.loadingDefinitions).toBe(false);
	});

	it('refreshes head metadata without changing the selected earlier revision', async () => {
		const bundle = vi.fn(async (digest: string) => bundleFor(digest));
		const validate = vi.fn(async () => validation({ topic: 'text' }));
		const detail = vi
			.fn<WorkflowDefinitionApi['detail']>()
			.mockResolvedValueOnce({
				definition: revision('a', 2),
				revisions: [revision('a', 2), revision('a', 1)],
			})
			.mockResolvedValueOnce({
				definition: revision('a', 3),
				revisions: [revision('a', 3), revision('a', 2)],
			});
		const browser = new WorkflowDefinitionBrowser(api({ detail, bundle, validate }));
		await browser.selectDefinition('a');
		await flush();
		await browser.selectRevision(browser.revisions[1]!);
		expect(browser.ready).toBe(true);
		expect(browser.selectedRevision).toEqual(revision('a', 1));
		const bundleCalls = bundle.mock.calls.length;
		const validateCalls = validate.mock.calls.length;
		await browser.refreshHead();
		expect(browser.selectedRevision).toEqual(revision('a', 1));
		expect(browser.prepared?.revision).toEqual(revision('a', 1));
		expect(browser.ready).toBe(true);
		expect(browser.selectedDefinition).toEqual(revision('a', 3));
		expect(browser.revisions).toEqual([revision('a', 3), revision('a', 2), revision('a', 1)]);
		expect(bundle).toHaveBeenCalledTimes(bundleCalls);
		expect(validate).toHaveBeenCalledTimes(validateCalls);
	});

	it('returns only the freshly loaded rows for each page', async () => {
		const list = vi
			.fn<WorkflowDefinitionApi['list']>()
			.mockResolvedValueOnce({
				definitions: [revision('a', 2), revision('b', 1)],
				nextCursor: 'c1',
			})
			.mockResolvedValueOnce({ definitions: [revision('b', 1), revision('c', 1)] });
		const browser = new WorkflowDefinitionBrowser(api({ list }));
		expect(await browser.loadDefinitions()).toEqual([revision('a', 2), revision('b', 1)]);
		expect(await browser.loadDefinitions(true)).toEqual([revision('b', 1), revision('c', 1)]);
		expect(browser.definitions.map((entry) => entry.definitionId)).toEqual(['a', 'b', 'c']);
	});

	it('returns no fresh rows when a list refresh fails', async () => {
		const list = vi
			.fn<WorkflowDefinitionApi['list']>()
			.mockRejectedValueOnce(new Error('Synthetic list failure'));
		const browser = new WorkflowDefinitionBrowser(api({ list }));
		expect(await browser.loadDefinitions()).toEqual([]);
		expect(browser.error).toBe('Synthetic list failure');
	});

	it('aborts in-flight work on dispose and ignores late results', async () => {
		const detailReply = Promise.withResolvers<WorkflowDefinitionResponse>();
		const browser = new WorkflowDefinitionBrowser(api({ detail: () => detailReply.promise }));
		const loading = browser.selectDefinition('a');
		browser.dispose();
		expect(browser.loadingRevisions).toBe(false);
		detailReply.resolve({ definition: revision('a', 2), revisions: [revision('a', 2)] });
		await loading;
		await flush();
		expect(browser.revisions).toEqual([]);
		expect(browser.preparing).toBe(false);
		await browser.loadDefinitions();
		expect(browser.definitions).toEqual([]);
	});
});
