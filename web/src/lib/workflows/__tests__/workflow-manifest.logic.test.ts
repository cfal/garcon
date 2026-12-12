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
		bundle: { entry: request.entry, files },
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
			entry: 'workflow.lua',
			helpers: ['helpers/a.lua', 'helpers/b.lua'],
			captured: null,
		},
		deps,
	);
	return { manifest, deps, requests, onCaptured };
}

describe('workflow manifest capture', () => {
	it('overlays unsaved Files buffers and pins revisions of open documents', async () => {
		const entry = document('workflow.lua', 'return workflow { name = "Edited" }', { dirty: true });
		const helper = document('helpers/a.lua', 'disk helpers/a.lua');
		const elsewhere = document('helpers/b.lua', 'other root', { canonicalFileRootPath: '/other' });
		const { manifest, deps, requests, onCaptured } = harness([entry, helper, elsewhere]);
		expect(await manifest.capture()).toBe(true);
		expect(deps.resolveRoot).toHaveBeenCalledWith('local', '/synthetic/./project', 'workflow.lua');
		expect(requests[0]).toEqual({
			executorId: 'local',
			projectPath: '/synthetic/./project',
			entry: 'workflow.lua',
			files: [
				{
					path: 'workflow.lua',
					expectedRevision: 'rev-workflow.lua',
					buffer: {
						identity: {
							executorId: 'local',
							canonicalFileRootPath: ROOT,
							normalizedRelativePath: 'workflow.lua',
						},
						content: 'return workflow { name = "Edited" }',
					},
				},
				{ path: 'helpers/a.lua', expectedRevision: 'rev-helpers/a.lua' },
				{ path: 'helpers/b.lua' },
			],
		});
		expect(manifest.bundle?.files['workflow.lua']).toBe('return workflow { name = "Edited" }');
		expect(manifest.revision).toBe(1);
		expect(manifest.rootPath).toBe(ROOT);
		expect(onCaptured).toHaveBeenCalledTimes(1);
		expect(manifest.stale).toBe(false);
	});

	it('marks the capture stale when an open buffer or the manifest changes', async () => {
		const entry = document('workflow.lua', 'disk workflow.lua');
		const { manifest } = harness([entry]);
		await manifest.capture();
		expect(manifest.stale).toBe(false);
		entry.content = 'return workflow { changed = true }';
		expect(manifest.changedSinceCapture).toEqual(['workflow.lua']);
		expect(manifest.stale).toBe(true);
		entry.content = 'disk workflow.lua';
		expect(manifest.stale).toBe(false);
		manifest.removeHelper('helpers/b.lua');
		expect(manifest.manifestChanged).toBe(true);
	});

	it('keeps the previous capture usable when a recapture fails', async () => {
		let fail = false;
		const { manifest } = harness([], async (request) => {
			if (fail) throw new ApiError(409, 'Synthetic conflict', 'FILE_REVISION_CONFLICT');
			return response(request, { 'workflow.lua': 'captured', 'helpers/a.lua': 'a', 'helpers/b.lua': 'b' });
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
		expect(manifest.bundle?.files['workflow.lua']).toBe('captured');
	});

	it('validates helper paths before they enter the manifest', () => {
		const { manifest } = harness([]);
		expect(manifest.addHelper('../escape.lua')).toBe('invalid');
		expect(manifest.addHelper('/absolute.lua')).toBe('invalid');
		expect(manifest.addHelper('helpers/a.lua')).toBe('duplicate');
		expect(manifest.addHelper('Helpers/A.lua')).toBe('duplicate');
		expect(manifest.addHelper(' helpers/c.lua ')).toBeNull();
		expect(manifest.paths).toContain('helpers/c.lua');
	});

	it('round-trips persisted manifests and drops unsafe paths', () => {
		const parsed = parseManifestSnapshot({
			executorId: 'local',
			projectPath: '/p',
			rootPath: ROOT,
			entry: 'workflow.lua',
			helpers: ['ok.lua', '../bad.lua', 'ok.lua', 'workflow.lua'],
			captured: {
				bundleDigest: 'sha256:x',
				bundle: {
					entry: 'workflow.lua',
					files: { 'workflow.lua': 'x' },
					semanticsVersion: 'garcon-workflows/2 lua-5.4',
				},
				files: [{ path: 'workflow.lua', revision: 'r', origin: 'file' }],
				capturedAt: '2026-12-11T00:00:00Z',
			},
		});
		expect(parsed?.helpers).toEqual(['ok.lua']);
		expect(
			parseManifestSnapshot({
				executorId: 'local',
				projectPath: '/p',
				entry: 'Main.lua',
				helpers: ['main.lua', 'Lib.lua', 'lib.lua'],
			})?.helpers,
		).toEqual(['Lib.lua']);
		expect(parsed?.captured?.bundle.files['workflow.lua']).toBe('x');
		expect(parsed?.captured?.bundle.semanticsVersion).toBe('garcon-workflows/2 lua-5.4');
		expect(parseManifestSnapshot({ executorId: 'local', projectPath: '/p', entry: '../x.lua' })).toBeNull();
	});
});

describe('workflow manifest Files buffers', () => {
	it('overlays an unsaved buffer opened from a parent folder root', async () => {
		const parent = document('project/workflow.lua', 'return workflow { name = "Parent buffer" }', {
			canonicalFileRootPath: '/synthetic',
			dirty: true,
			loadedRevision: 'rev-parent',
		});
		const { manifest, requests } = harness([parent]);
		expect(await manifest.capture()).toBe(true);
		expect(requests[0].files[0]).toEqual({
			path: 'workflow.lua',
			expectedRevision: 'rev-parent',
			buffer: {
				identity: {
					executorId: 'local',
					canonicalFileRootPath: '/synthetic',
					normalizedRelativePath: 'project/workflow.lua',
				},
				content: 'return workflow { name = "Parent buffer" }',
			},
		});
		expect(manifest.documentFor('workflow.lua')).toBe(parent);
		expect(manifest.unsavedPaths().has('workflow.lua')).toBe(true);
	});

	it('ignores documents from another executor', async () => {
		const remote = document('workflow.lua', 'remote', { executorId: 'remote', dirty: true });
		const { manifest, requests } = harness([remote]);
		await manifest.capture();
		expect(requests[0].files[0]).toEqual({ path: 'workflow.lua' });
	});

	it.each([
		['loading', [document('workflow.lua', '', { loading: true })]],
		['no-baseline', [document('workflow.lua', 'edited', { dirty: true, loadedRevision: null })]],
		[
			'ambiguous',
			[
				document('workflow.lua', 'one', { dirty: true }),
				document('project/workflow.lua', 'two', { canonicalFileRootPath: '/synthetic' }),
			],
		],
	] as const)('refuses to capture over a %s buffer without contacting the executor', async (reason, documents) => {
		const { manifest, requests } = harness([...documents]);
		expect(await manifest.capture()).toBe(false);
		expect(requests).toHaveLength(0);
		expect(manifest.failure).toEqual({ kind: 'buffer', reason, path: 'workflow.lua' });
		expect(manifest.captured).toBeNull();
	});
});
