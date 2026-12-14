import { WORKFLOW_SEMANTICS } from '$shared/workflow-types';
import { describe, expect, it, vi } from 'vitest';
import type {
	WorkflowBundleResponse,
	WorkflowDefinition,
	WorkflowDefinitionResponse,
	WorkflowValidateResponse,
} from '$shared/workflow-types';
import {
	WorkflowDefinitionBrowser,
	type WorkflowDefinitionApi,
} from '../definitions/workflow-definition-browser.svelte.js';

function revision(definitionId: string, number: number): WorkflowDefinition {
	return { definitionId, name: `Synthetic ${definitionId}`, revision: number, bundleDigest: `sha256:${definitionId}-${number}` };
}

function bundleFor(digest: string): WorkflowBundleResponse {
	return { bundleDigest: digest, bundle: { semanticsVersion: WORKFLOW_SEMANTICS, entry: 'main.py', files: { 'main.py': `# ${digest}` } } };
}

function validation(inputs: Record<string, 'text'>): WorkflowValidateResponse {
	return {
		draftRevision: 0,
		bundleDigest: 'sha256:any',
		program: { name: 'Synthetic', inputs, actions: [] },
		diagnostics: [],
	};
}

function deferred<T>() {
	return Promise.withResolvers<T>();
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
		await browser.selectRevision(browser.revisions[1]);
		expect(browser.ready).toBe(true);
		expect(browser.prepared?.revision).toEqual(revision('a', 1));
		expect(bundle).toHaveBeenCalledWith('sha256:a-1', expect.any(AbortSignal));
		expect(browser.prepared?.program?.inputs).toEqual({ topic: 'text' });
	});

	it('ignores a late revision list from a previously selected definition', async () => {
		const pending = new Map<string, PromiseWithResolvers<WorkflowDefinitionResponse>>();
		const browser = new WorkflowDefinitionBrowser(
			api({
				detail: (id) => {
					const reply = deferred<WorkflowDefinitionResponse>();
					pending.set(id, reply);
					return reply.promise;
				},
			}),
		);
		const first = browser.selectDefinition('a');
		const second = browser.selectDefinition('b');
		pending.get('b')!.resolve({ definition: revision('b', 1), revisions: [revision('b', 1)] });
		await second;
		pending.get('a')!.resolve({ definition: revision('a', 2), revisions: [revision('a', 2), revision('a', 1)] });
		await first;
		expect(browser.selectedDefinitionId).toBe('b');
		expect(browser.revisions).toEqual([revision('b', 1)]);
		expect(browser.loadingRevisions).toBe(false);
	});

	it('only prepares the most recently selected revision and blocks commands while preparing', async () => {
		const replies = new Map<string, PromiseWithResolvers<WorkflowBundleResponse>>();
		const browser = new WorkflowDefinitionBrowser(
			api({
				bundle: (digest) => {
					const reply = deferred<WorkflowBundleResponse>();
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
		const started = deferred<AbortSignal>();
		const reply = deferred<WorkflowValidateResponse>();
		const browser = new WorkflowDefinitionBrowser(api({
			validate: (_, signal) => {
				started.resolve(signal);
				return reply.promise;
			},
		}));
		await browser.selectDefinition('a');
		const pending = browser.selectRevision(revision('a', 1));
		const signal = await started.promise;
		await browser.selectDefinition('b');
		await browser.selectDefinition('a');
		expect(signal.aborted).toBe(true);
		reply.resolve(validation({ topic: 'text' }));
		await pending;
		expect(browser.prepared).toBeNull();
		expect(browser.preparing).toBe(false);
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
		const browser = new WorkflowDefinitionBrowser(api({ bundle: async () => bundleFor('sha256:other') }));
		await browser.selectDefinition('a');
		await browser.selectRevision(revision('a', 1));
		expect(browser.prepared).toBeNull();
		expect(browser.error).toContain('does not match sha256:');
	});

	it('pages revisions without duplicates', async () => {
		const detail = vi
			.fn<WorkflowDefinitionApi['detail']>()
			.mockResolvedValueOnce({ definition: revision('a', 3), revisions: [revision('a', 3), revision('a', 2)], nextCursor: 'c1' })
			.mockResolvedValueOnce({ definition: revision('a', 3), revisions: [revision('a', 2), revision('a', 1)] });
		const browser = new WorkflowDefinitionBrowser(api({ detail }));
		await browser.selectDefinition('a');
		await browser.loadMoreRevisions();
		expect(detail).toHaveBeenLastCalledWith('a', 'c1', expect.any(AbortSignal));
		expect(browser.revisions.map((entry) => entry.revision)).toEqual([3, 2, 1]);
		expect(browser.revisionsCursor).toBeNull();
	});
});
