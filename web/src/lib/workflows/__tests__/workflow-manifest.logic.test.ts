import { WORKFLOW_SEMANTICS } from '$shared/workflow-types';
import { describe, expect, it, vi } from 'vitest';
import type { WorkflowCaptureRequest, WorkflowCaptureResponse } from '$shared/workflow-capture';
import { ApiError } from '$lib/api/client.js';
import {
	WorkflowManifestState,
	parseManifestSnapshot,
	type WorkflowManifestDeps,
	type WorkflowManifestDocument,
} from '../manifest/workflow-manifest.svelte.js';

const ROOT = '/synthetic/project';

function document(
	relativePath: string,
	content: string,
	overrides: Partial<WorkflowManifestDocument> = {},
): WorkflowManifestDocument & { content: string } {
	return {
		executorId: 'local',
		canonicalFileRootPath: ROOT,
		relativePath,
		dirty: false,
		loading: false,
		loadedRevision: `rev-${relativePath}`,
		content,
		currentContent() {
			return this.content;
		},
		...overrides,
	};
}

function response(request: WorkflowCaptureRequest, files: Record<string, string>): WorkflowCaptureResponse {
	return {
		executorId: request.executorId,
		rootPath: ROOT,
		bundleDigest: 'sha256:synthetic-capture',
		bundle: { semanticsVersion: WORKFLOW_SEMANTICS, entry: request.entry, files },
		files: request.files.map((file) => ({
			path: file.path,
			revision: file.expectedRevision ?? `disk-${file.path}`,
			origin: file.buffer ? 'buffer' : 'file',
		})),
	};
}

function harness(documents: WorkflowManifestDocument[], capture?: WorkflowManifestDeps['capture']) {
	const requests: WorkflowCaptureRequest[] = [];
	const onCaptured = vi.fn();
	const deps: WorkflowManifestDeps = {
		capture:
			capture ??
			(async (request) => {
				requests.push(request);
				return response(
					request,
					Object.fromEntries(
						request.files.map((file) => [file.path, file.buffer?.content ?? `disk ${file.path}`]),
					),
				);
			}),
		resolveRoot: vi.fn(async () => ROOT),
		documents: () => documents,
		onCaptured,
		onChange: vi.fn(),
	};
	const manifest = new WorkflowManifestState(
		{
			executorId: 'local',
			projectPath: '/synthetic/./project',
			rootPath: null,
			entry: 'workflow.py',
			helpers: ['helpers/a.py', 'helpers/b.py'],
			captured: null,
		},
		deps,
	);
	return { manifest, deps, requests, onCaptured };
}

describe('workflow manifest capture', () => {
	it('overlays unsaved Files buffers and pins revisions of open documents', async () => {
		const entry = document('workflow.py', 'workflow(name="Edited", run=run)', { dirty: true });
		const helper = document('helpers/a.py', 'disk helpers/a.py');
		const elsewhere = document('helpers/b.py', 'other root', { canonicalFileRootPath: '/other' });
		const { manifest, deps, requests, onCaptured } = harness([entry, helper, elsewhere]);
		expect(await manifest.capture()).toBe(true);
		expect(deps.resolveRoot).toHaveBeenCalledWith('local', '/synthetic/./project', 'workflow.py');
		expect(requests[0]).toEqual({
			executorId: 'local',
			projectPath: '/synthetic/./project',
			entry: 'workflow.py',
			files: [
				{
					path: 'workflow.py',
					expectedRevision: 'rev-workflow.py',
					buffer: {
						identity: {
							executorId: 'local',
							canonicalFileRootPath: ROOT,
							normalizedRelativePath: 'workflow.py',
						},
						content: 'workflow(name="Edited", run=run)',
					},
				},
				{ path: 'helpers/a.py', expectedRevision: 'rev-helpers/a.py' },
				{ path: 'helpers/b.py' },
			],
		});
		expect(manifest.bundle?.files['workflow.py']).toBe('workflow(name="Edited", run=run)');
		expect(manifest.revision).toBe(1);
		expect(manifest.rootPath).toBe(ROOT);
		expect(onCaptured).toHaveBeenCalledTimes(1);
		expect(manifest.stale).toBe(false);
	});

	it('marks the capture stale when an open buffer or the manifest changes', async () => {
		const entry = document('workflow.py', 'disk workflow.py');
		const { manifest } = harness([entry]);
		await manifest.capture();
		expect(manifest.stale).toBe(false);
		entry.content = 'changed = True';
		expect(manifest.changedSinceCapture).toEqual(['workflow.py']);
		expect(manifest.stale).toBe(true);
		entry.content = 'disk workflow.py';
		expect(manifest.stale).toBe(false);
		manifest.removeHelper('helpers/b.py');
		expect(manifest.manifestChanged).toBe(true);
	});

	it('keeps the previous capture usable when a recapture fails', async () => {
		let fail = false;
		const { manifest } = harness([], async (request) => {
			if (fail) throw new ApiError(409, 'Synthetic conflict', 'FILE_REVISION_CONFLICT');
			return response(request, { 'workflow.py': 'captured', 'helpers/a.py': 'a', 'helpers/b.py': 'b' });
		});
		await manifest.capture();
		const digest = manifest.captured?.bundleDigest;
		fail = true;
		expect(await manifest.capture()).toBe(false);
		expect(manifest.failure).toEqual({
			kind: 'request',
			message: 'Synthetic conflict',
			code: 'FILE_REVISION_CONFLICT',
		});
		expect(manifest.captured?.bundleDigest).toBe(digest);
		expect(manifest.bundle?.files['workflow.py']).toBe('captured');
	});

	it('validates helper paths before they enter the manifest', () => {
		const { manifest } = harness([]);
		expect(manifest.addHelper('../escape.py')).toBe('invalid');
		expect(manifest.addHelper('/absolute.py')).toBe('invalid');
		expect(manifest.addHelper('helpers/a.py')).toBe('duplicate');
		expect(manifest.addHelper('Helpers/A.py')).toBe('duplicate');
		expect(manifest.addHelper(' helpers/c.py ')).toBeNull();
		expect(manifest.paths).toContain('helpers/c.py');
	});

	it('round-trips persisted manifests and drops unsafe paths', () => {
		const parsed = parseManifestSnapshot({
			executorId: 'local',
			projectPath: '/p',
			rootPath: ROOT,
			entry: 'workflow.py',
			helpers: ['ok.py', '../bad.py', 'ok.py', 'workflow.py'],
			captured: {
				bundleDigest: 'sha256:x',
				bundle: {
					semanticsVersion: WORKFLOW_SEMANTICS,
					entry: 'workflow.py',
					files: { 'workflow.py': 'x' },
				},
				files: [{ path: 'workflow.py', revision: 'r', origin: 'file' }],
				capturedAt: '2026-12-11T00:00:00Z',
			},
		});
		expect(parsed?.helpers).toEqual(['ok.py']);
		expect(
			parseManifestSnapshot({
				executorId: 'local',
				projectPath: '/p',
				entry: 'Main.py',
				helpers: ['main.py', 'Lib.py', 'lib.py'],
			})?.helpers,
		).toEqual(['Lib.py']);
		expect(parsed?.captured?.bundle.files['workflow.py']).toBe('x');
		expect(parsed?.captured?.bundle.semanticsVersion).toBe('garcon-workflows/3 monty-1.7.0');
		expect(parseManifestSnapshot({ executorId: 'local', projectPath: '/p', entry: '../x.py' })).toBeNull();
	});
});

describe('workflow manifest Files buffers', () => {
	it('overlays an unsaved buffer opened from a parent folder root', async () => {
		const parent = document('project/workflow.py', 'workflow(name="Parent buffer", run=run)', {
			canonicalFileRootPath: '/synthetic',
			dirty: true,
			loadedRevision: 'rev-parent',
		});
		const { manifest, requests } = harness([parent]);
		expect(await manifest.capture()).toBe(true);
		expect(requests[0].files[0]).toEqual({
			path: 'workflow.py',
			expectedRevision: 'rev-parent',
			buffer: {
				identity: {
					executorId: 'local',
					canonicalFileRootPath: '/synthetic',
					normalizedRelativePath: 'project/workflow.py',
				},
				content: 'workflow(name="Parent buffer", run=run)',
			},
		});
		expect(manifest.documentFor('workflow.py')).toBe(parent);
		expect(manifest.unsavedPaths().has('workflow.py')).toBe(true);
	});

	it('ignores documents from another executor', async () => {
		const remote = document('workflow.py', 'remote', { executorId: 'remote', dirty: true });
		const { manifest, requests } = harness([remote]);
		await manifest.capture();
		expect(requests[0].files[0]).toEqual({ path: 'workflow.py' });
	});

	it.each([
		['loading', [document('workflow.py', '', { loading: true })]],
		['no-baseline', [document('workflow.py', 'edited', { dirty: true, loadedRevision: null })]],
		[
			'ambiguous',
			[
				document('workflow.py', 'one', { dirty: true }),
				document('project/workflow.py', 'two', { canonicalFileRootPath: '/synthetic' }),
			],
		],
	] as const)('refuses to capture over a %s buffer without contacting the executor', async (reason, documents) => {
		const { manifest, requests } = harness([...documents]);
		expect(await manifest.capture()).toBe(false);
		expect(requests).toHaveLength(0);
		expect(manifest.failure).toEqual({ kind: 'buffer', reason, path: 'workflow.py' });
		expect(manifest.captured).toBeNull();
	});
});
